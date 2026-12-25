use crate::at::At;
use crate::command::{Command, CommandError, StopMode};
use crate::loop_region::LoopTooShort;
use crate::transport::{PendingJump, Playback, Queued, Transport};
use arrayvec::ArrayVec;
use tutti_units::{Beat, Frame};

const CAPACITY: usize = 32;

/// A command not yet applied.
#[derive(Clone, Debug)]
struct Pending {
    command: Command,
    /// The first frame it can take effect on, from which its time is resolved.
    from: Frame,
}

/// When a pending command is due under the snapshot in force.
#[derive(Clone, Copy)]
struct Due {
    frame: Frame,
    /// The time it names passed before it could be resolved to a frame.
    passed: bool,
}

/// The sans-IO state machine that turns [`Command`]s into [`Transport`] snapshots.
///
/// It has no thread, clock or I/O: the caller says which frame it is. Call
/// [`command`](Self::command) to queue a change, [`deadline`](Self::deadline) for the frame of
/// the next one, and [`advance`](Self::advance) on reaching it; publish the snapshot either of
/// them returns. A queued start or seek changes the snapshot before it applies
/// ([`Transport::pending_jump`]).
///
/// `now` is the first frame not yet rendered. It must not go backwards; an earlier one is read
/// as the frame of the last change.
///
/// # When a command takes effect
///
/// A command takes effect on the `now` of the [`advance`](Self::advance) that applies it, so
/// that advance has to be called with the [`deadline`](Self::deadline) itself, as by cutting a
/// block there. One applied after its frame still applies, on `now`, and is counted
/// ([`late_commands`](Self::late_commands)). [`At::NextBlock`] is never late.
///
/// A time is resolved against the snapshot in force, and again after each change: a tempo
/// change moves the frame of a pending beat, grid line or bar line, and a meter change that of
/// a grid line or bar line. A beat that the transport has not
/// reached waits, also while stopped or while a loop keeps playback from it; one already
/// behind is late. Commands due on the same frame apply in the order given.
///
/// # Examples
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{At, Command, Machine, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// let mut machine = Machine::new(transport);
///
/// machine.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
/// assert_eq!(machine.deadline(), Some(Frame::new(96_000)));
/// let playing = machine.advance(Frame::new(96_000)).unwrap();
/// assert_eq!(playing.position_at(Frame::new(120_000)).beat, Beat::new(1.0));
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Machine {
    transport: Transport,
    pending: ArrayVec<Pending, CAPACITY>,
    /// The frame of the last change.
    clock: Frame,
    play_start: Beat,
    late: u64,
}

impl Machine {
    /// The most commands pending at once.
    pub const CAPACITY: usize = CAPACITY;

    /// Creates a machine at `transport`, with nothing pending.
    #[must_use]
    pub fn new(mut transport: Transport) -> Self {
        let (clock, play_start) = match transport.playback() {
            Playback::Stopped { beat } => (Frame::ZERO, beat),
            Playback::Playing { since, from, .. } => (since, from),
        };
        // A new machine has nothing queued.
        transport.set_queued(None);
        Self {
            transport,
            pending: ArrayVec::new(),
            clock,
            play_start,
            late: 0,
        }
    }

    /// Returns the snapshot in force.
    #[must_use]
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Returns how many commands are pending.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Returns how many commands have been applied after the time they named, since the
    /// machine was made.
    #[must_use]
    pub fn late_commands(&self) -> u64 {
        self.late
    }

    /// Queues `command`, given at `now`, and returns the new snapshot if that changed it.
    /// Where the transport is changes only at [`advance`](Self::advance); what this changes
    /// is [`Transport::pending_jump`].
    ///
    /// A loop is checked against the tempo map in force and every pending one, and a tempo map
    /// against the loop in force and every pending one, so that a queued command cannot fail
    /// when it is applied. That refuses some pairs the queue's order would never put together.
    ///
    /// # Errors
    ///
    /// A [`CommandError`], which gives the command back: the queue is full, a figure is not
    /// one, a play is timed at a beat, or a loop would be shorter than the largest block.
    pub fn command(
        &mut self,
        command: Command,
        now: Frame,
    ) -> Result<Option<&Transport>, CommandError> {
        let at = command.at();
        let seek_is_valid = !matches!(&command, Command::Seek { to, .. } if !to.get().is_finite());
        if !at.is_valid() || !seek_is_valid {
            return Err(CommandError::Invalid(command));
        }
        if matches!(
            command,
            Command::Play {
                at: At::Beat(_),
                ..
            }
        ) {
            return Err(CommandError::PlayAtBeat(command));
        }
        if let Err(reason) = self.check_loops(&command) {
            return Err(CommandError::LoopTooShort { command, reason });
        }
        let from = now.max(self.clock);
        self.pending
            .try_push(Pending { command, from })
            .map_err(|full| CommandError::Full(full.element().command))?;
        Ok(self.restate().then_some(&self.transport))
    }

    /// Returns the frame of the next pending command, or `None` when nothing is pending that
    /// has a frame: a beat waits while the transport does not reach it.
    ///
    /// A command already due gives the first frame it can take effect on.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.pending
            .iter()
            .filter_map(|p| Some(self.due(p)?.frame.max(p.from)))
            .min()
    }

    /// Applies every command due at or before `now`, on `now`, and returns the new snapshot if
    /// that changed it.
    ///
    /// A change can make another command due on `now`, such as a beat the change moves the
    /// position to; it applies in the same call, so [`deadline`](Self::deadline) is past `now`
    /// or `None` afterwards.
    pub fn advance(&mut self, now: Frame) -> Option<&Transport> {
        let now = now.max(self.clock);
        let queued = self.pending.len();
        let mut changed = false;
        // Each pass that goes on has applied a command, so there are at most CAPACITY.
        for _ in 0..CAPACITY {
            if !self.apply_due(now) {
                break;
            }
            changed = true;
            self.clock = now;
            for pending in &mut self.pending {
                pending.from = pending.from.max(now);
            }
        }
        // With the queue as it was and nothing applied, what it says is as it was.
        if changed || self.pending.len() != queued {
            changed |= self.restate();
        }
        changed.then_some(&self.transport)
    }

    /// States the earliest queued start or seek in the snapshot, and says whether that
    /// changed it.
    fn restate(&mut self) -> bool {
        let next = self.next_jump();
        let changed = next != self.transport.queued();
        self.transport.set_queued(next);
        changed
    }

    /// The first queued command that will start playback or seek, in the order they apply.
    fn next_jump(&self) -> Option<Queued> {
        // As `apply_due` orders what is due together: by the frame named, then as given.
        let mut queue: ArrayVec<(Frame, usize, Frame), CAPACITY> = self
            .pending
            .iter()
            .enumerate()
            .filter_map(|(index, p)| {
                let due = self.due(p)?;
                let on = due.frame.max(p.from);
                let order = match p.command.at() {
                    At::NextBlock => on,
                    _ => due.frame,
                };
                Some((order, index, on))
            })
            .collect();
        queue.sort_unstable();

        // Where the position is left by the stops before it: `None` while playing.
        let mut stopped = match self.transport.playback() {
            Playback::Stopped { beat } => Some(beat),
            Playback::Playing { .. } => None,
        };
        let mut roll_frame = self.transport.roll_frame();
        let mut play_start = self.play_start;
        // The start or seek found: its frame, the beat it seeks to and whether it moves.
        let mut found = None;
        let mut target = None;
        let mut moves = false;
        for &(_, index, frame) in &queue {
            // What applies with the one found still says where it leaves the transport.
            if found.is_some_and(|on| frame > on) {
                continue;
            }
            match self.pending[index].command {
                Command::Play { .. } => {
                    if let Some(beat) = stopped {
                        play_start = beat;
                        target = target.or(stopped);
                        stopped = None;
                        roll_frame = Some(frame);
                        found = found.or(Some(frame));
                    }
                }
                Command::Seek { to, .. } => {
                    target = Some(to);
                    stopped = stopped.map(|_| to);
                    moves = true;
                    found = found.or(Some(frame));
                }
                Command::Stop { mode, .. } => {
                    let here = match (stopped, target) {
                        (Some(beat), _) => beat,
                        (None, Some(to)) if moves => to,
                        (None, _) => self.transport.position_at(frame).beat,
                    };
                    let to = match mode {
                        StopMode::Stop => Beat::ZERO,
                        StopMode::Pause => here,
                        StopMode::ReturnToStart => play_start,
                    };
                    // Only a stop on the frame found moves the position there.
                    moves = found.is_some() && (moves || to != here);
                    stopped = Some(to);
                    roll_frame = None;
                }
                Command::Loop { .. } | Command::Tempo { .. } | Command::Meter { .. } => {}
            }
        }
        if let (Some(frame), Some(target)) = (found, target) {
            return Some(Queued {
                jump: PendingJump {
                    beat: stopped.unwrap_or(target),
                    frame: Some(frame),
                    rolls: stopped.is_none(),
                },
                roll_frame,
                moves,
            });
        }
        // What has no frame yet.
        self.pending
            .iter()
            .filter(|p| self.due(p).is_none())
            .find_map(|p| match p.command {
                Command::Seek { to, .. } => Some((to, stopped.is_none())),
                Command::Play { .. } => stopped.map(|beat| (beat, true)),
                _ => None,
            })
            .map(|(beat, rolls)| Queued {
                jump: PendingJump {
                    beat,
                    frame: None,
                    rolls,
                },
                roll_frame: None,
                moves: false,
            })
    }

    /// Applies the commands due under the snapshot in force, and says whether it changed.
    fn apply_due(&mut self, now: Frame) -> bool {
        // All that is due is found before any is applied: one does not move another that was
        // due with it.
        let mut due: ArrayVec<(Frame, usize, bool), CAPACITY> = self
            .pending
            .iter()
            .enumerate()
            .filter_map(|(index, p)| {
                let due = self.due(p)?;
                // The next block is the one `now` begins, whenever that is.
                let frame = match p.command.at() {
                    At::NextBlock => now,
                    _ => due.frame,
                };
                (due.frame <= now).then_some((frame, index, due.passed))
            })
            .collect();
        if due.is_empty() {
            return false;
        }
        due.sort_unstable();

        let mut queue: ArrayVec<Option<Pending>, CAPACITY> =
            self.pending.drain(..).map(Some).collect();
        let mut changed = false;
        for (frame, index, passed) in due {
            if let Some(pending) = queue[index].take() {
                self.late += u64::from(passed || frame < now);
                changed |= self.apply(pending.command, now);
            }
        }
        self.pending.extend(queue.into_iter().flatten());
        changed
    }

    fn due(&self, pending: &Pending) -> Option<Due> {
        let from = pending.from;
        let on = |frame| Due {
            frame,
            passed: false,
        };
        match pending.command.at() {
            At::Frame(frame) => Some(on(frame)),
            At::NextBlock => Some(on(from)),
            At::NextGrid(grid) => self.transport.next_grid_frame(grid, from).map(on),
            At::NextBar => self.transport.next_bar_frame(from).map(on),
            At::Beat(beat) => {
                if matches!(self.transport.playback(), Playback::Stopped { .. }) {
                    return None;
                }
                match self.transport.next_frame_at(beat, from) {
                    Some(frame) => Some(on(frame)),
                    None => (beat < self.transport.position_at(from).beat).then_some(Due {
                        frame: from,
                        passed: true,
                    }),
                }
            }
        }
    }

    /// Whether every loop and tempo map that could be in force together with `command`'s would
    /// leave the loop long enough.
    fn check_loops(&self, command: &Command) -> Result<(), LoopTooShort> {
        let queued = self.pending.iter().map(|p| &p.command);
        match command {
            Command::Loop {
                region: Some(region),
                ..
            } => {
                let maps = queued.filter_map(|c| match c {
                    Command::Tempo { map, .. } => Some(map),
                    _ => None,
                });
                [self.transport.tempo_map()]
                    .into_iter()
                    .chain(maps)
                    .try_for_each(|map| self.transport.check_loop(map, *region))
            }
            Command::Tempo { map, .. } => {
                let regions = queued.filter_map(|c| match c {
                    Command::Loop { region, .. } => *region,
                    _ => None,
                });
                self.transport
                    .loop_region()
                    .into_iter()
                    .chain(regions)
                    .try_for_each(|region| self.transport.check_loop(map, region))
            }
            _ => Ok(()),
        }
    }

    /// Applies `command` on frame `now`, and says whether the snapshot changed.
    fn apply(&mut self, command: Command, now: Frame) -> bool {
        let beat = self.transport.position_at(now).beat;
        let playing = matches!(self.transport.playback(), Playback::Playing { .. });
        let stopped = |beat| Playback::Stopped { beat };
        let from_here = |from| Playback::Playing { since: now, from };
        // The position stays where it is from `now` on; playing on keeps it under a new anchor.
        let carried = if playing {
            from_here(beat)
        } else {
            stopped(beat)
        };
        match command {
            Command::Play { .. } => {
                if playing {
                    return false;
                }
                self.play_start = beat;
                self.transport.change(now, from_here(beat), false);
            }
            Command::Stop { mode, .. } => {
                let to = match mode {
                    StopMode::Stop => Beat::ZERO,
                    StopMode::Pause => beat,
                    StopMode::ReturnToStart => self.play_start,
                };
                if !playing && to == beat {
                    return false;
                }
                self.transport.change(now, stopped(to), to != beat);
            }
            Command::Seek { to, .. } => {
                let playback = if playing { from_here(to) } else { stopped(to) };
                self.transport.change(now, playback, true);
            }
            Command::Loop { region, .. } => {
                if region == self.transport.loop_region() {
                    return false;
                }
                self.transport.change(now, carried, false);
                self.transport.set_loop(region);
            }
            Command::Tempo { map, .. } => {
                if map == *self.transport.tempo_map() {
                    return false;
                }
                self.transport.change(now, carried, false);
                self.transport.set_tempo(map);
            }
            Command::Meter { map, .. } => {
                if map == *self.transport.meter_map() {
                    return false;
                }
                // The meter is no part of where the position is: the anchor stays, so every
                // frame reads the same beat, to the bit.
                self.transport.set_meter(map);
            }
        }
        true
    }
}
