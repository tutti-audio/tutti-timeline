use crate::at::At;
use crate::command::{Command, CommandError, CommandId, CommandOutcome, FinishedCommand, StopMode};
use crate::loop_region::LoopTooShort;
use crate::transport::{Change, Playback, Transport};
use alloc::sync::Arc;
use arrayvec::ArrayVec;
use tutti_units::{Beat, Frame};

const CAPACITY: usize = 32;

/// A command not yet applied.
#[derive(Clone, Debug)]
struct Pending {
    id: CommandId,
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

/// A command that [`Machine::command`] took.
#[derive(Clone, Copy, Debug)]
pub struct Queued<'a> {
    /// The number that [`Machine::finished`] names the command by.
    pub id: CommandId,
    /// The new snapshot to publish, or `None` if the command did not change it.
    pub transport: Option<&'a Transport>,
}

/// The sans-IO state machine that turns [`Command`]s into [`Transport`] snapshots.
///
/// It has no thread, clock or I/O: the caller says which frame it is. Call
/// [`command`](Self::command) to queue a change and [`advance`](Self::advance) as frames are
/// rendered, and publish the snapshot either of them returns. A snapshot holds the changes
/// queued after it ([`Transport::next_change`]), so its readers change on the right frame by
/// themselves, whenever `advance` is called.
///
/// # The two frames
///
/// The readers of a snapshot are not all on one frame. In a graph that compensates latency, a
/// node with latency after it renders frames that are heard later.
///
/// - [`command`](Self::command) takes the first frame that *no* reader has rendered: the frames
///   the graph has rendered, and the graph's output latency after them, and what is rendered
///   before the snapshot is published. A change queued from there is in time for every reader.
/// - [`advance`](Self::advance) takes the first frame that *not every* reader has rendered: the
///   frames the graph has rendered. It forgets what was before.
///
/// Both calls allocate, as they make a snapshot.
///
/// # When a command takes effect
///
/// A command takes effect on the frame its [`At`] names. A time that had passed when the command
/// was given is that of the first frame it can take effect on, and is counted
/// ([`late_commands`](Self::late_commands)). [`At::NextBlock`] is that frame, and never late.
///
/// A time is resolved against the snapshot in force, and again after each change: a tempo
/// change moves the frame of a pending beat, grid line or bar line, and a meter change that of
/// a grid line or bar line. A beat that the transport has not
/// reached waits, also while stopped or while a loop keeps playback from it; one already
/// behind is late. Commands due on the same frame apply in the order given.
///
/// A stop that takes effect cancels every pending play given before it, also when the transport
/// was stopped already: after a play for the next bar and then a stop, the bar starts nothing. It
/// does not cancel a play given after it. No other command cancels one.
///
/// [`finished`](Self::finished) tells how each command ended, and the frame of each that applied.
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
    /// The number of the next command.
    next_id: CommandId,
    /// Those that ended in the last `advance`, which had at most `CAPACITY` pending.
    finished: ArrayVec<FinishedCommand, CAPACITY>,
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
        transport.set_next(None);
        Self {
            transport,
            pending: ArrayVec::new(),
            clock,
            play_start,
            late: 0,
            next_id: CommandId::FIRST,
            finished: ArrayVec::new(),
        }
    }

    /// Returns the snapshot in force where [`advance`](Self::advance) was called for last, with the
    /// changes queued after it.
    #[must_use]
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Returns how many commands are pending.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Returns how many of the commands applied since the machine was made named a time that had
    /// passed when they were given.
    #[must_use]
    pub fn late_commands(&self) -> u64 {
        self.late
    }

    /// Returns the commands that ended in the last call of [`advance`](Self::advance), in the
    /// order they ended.
    ///
    /// Read it after each `advance`, which forgets those of the call before. No command ends in
    /// any other call.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandOutcome, Machine, StopMode, Transport};
    /// use tutti_units::{Frame, SampleRate, Samples};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # let tempo = TempoMap::constant(tutti_units::Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let now = Frame::new(1_000);
    /// let play = machine.command(Command::Play { at: At::NextBar }, now)?.id;
    /// let stop = Command::Stop { at: At::NextBlock, mode: StopMode::Pause };
    /// let stop = machine.command(stop, now)?.id;
    ///
    /// machine.advance(now);
    /// let ends: Vec<_> = machine.finished().iter().map(|end| (end.id, end.outcome)).collect();
    /// assert_eq!(ends, [
    ///     (stop, CommandOutcome::Applied { frame: now }),
    ///     (play, CommandOutcome::Cancelled),
    /// ]);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn finished(&self) -> &[FinishedCommand] {
        &self.finished
    }

    /// Queues `command` to take effect on `from` at the earliest, and returns its number, and the
    /// new snapshot if that changed it: the change is among those queued in it
    /// ([`Transport::next_change`]).
    ///
    /// `from` is the first frame that no reader of the snapshot has rendered, as the type's
    /// documentation says. One before the last change is read as the frame of that change.
    ///
    /// A loop is checked against the tempo map in force and every pending one, and a tempo map
    /// against the loop in force and every pending one, so that a queued command cannot fail
    /// when it is applied. That refuses some pairs the queue's order would never put together.
    ///
    /// # Errors
    ///
    /// A [`CommandError`], which gives the command back: the queue is full, a figure is not
    /// one, a play is timed at a beat, or a loop would be shorter than the largest block.
    pub fn command(&mut self, command: Command, from: Frame) -> Result<Queued<'_>, CommandError> {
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
        let from = from.max(self.clock);
        let id = self.next_id;
        self.pending
            .try_push(Pending { id, command, from })
            .map_err(|full| CommandError::Full(full.element().command))?;
        self.next_id = id.next();
        let changed = self.restate();
        Ok(Queued {
            id,
            transport: changed.then_some(&self.transport),
        })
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

    /// Applies every command due at or before `now`, each on its own frame, and returns the new
    /// snapshot if that changed it.
    ///
    /// `now` is the first frame that not every reader has rendered, as the type's documentation
    /// says. What a reader hears does not depend on when this is called: the snapshot before held
    /// the same changes. What [`command`](Self::command) accepts does: a command stays
    /// [pending](Self::pending), with its place in the queue and its loop or tempo map to check
    /// others against, until this passes its frame.
    pub fn advance(&mut self, now: Frame) -> Option<&Transport> {
        self.finished.clear();
        let queued = self.pending.len();
        let mut changed = false;
        // Each step applies a command, so there are at most CAPACITY.
        while let Some(frame) = self.deadline().filter(|frame| *frame <= now) {
            changed |= self.step(frame);
        }
        // With the queue as it was, what is queued after the snapshot is as it was.
        if self.pending.len() != queued {
            changed |= self.restate();
        }
        changed.then_some(&self.transport)
    }

    /// Applies what is due on `frame`, the [`deadline`](Self::deadline), and says whether the
    /// snapshot changed.
    fn step(&mut self, frame: Frame) -> bool {
        let changed = self.apply_due(frame);
        self.clock = frame;
        for pending in &mut self.pending {
            pending.from = pending.from.max(frame);
        }
        changed
    }

    /// Puts the queued changes in the snapshot, and says whether that changed it.
    fn restate(&mut self) -> bool {
        // The queue is applied on a copy: a change can move, or make due, the ones after it.
        let mut ahead = self.clone();
        ahead.transport.set_next(None);
        // What ends on the copy has not ended here.
        ahead.finished.clear();
        let mut changes: ArrayVec<Change, CAPACITY> = ArrayVec::new();
        while let Some(frame) = ahead.deadline() {
            if !ahead.step(frame) {
                continue;
            }
            let transport = ahead.transport.clone();
            match changes.last_mut() {
                Some(last) if last.frame == frame => last.transport = transport,
                _ => changes.push(Change { frame, transport }),
            }
        }
        let next = changes.into_iter().rev().fold(None, |after, mut change| {
            change.transport.set_next(after);
            Some(Arc::new(change))
        });
        let mut transport = self.transport.clone();
        transport.set_next(next);
        let changed = transport != self.transport;
        self.transport = transport;
        changed
    }

    /// Applies the commands due under the snapshot in force, and says whether it changed.
    fn apply_due(&mut self, now: Frame) -> bool {
        // All that is due is found before any is applied: one does not move another that was
        // due with it. They apply in the order given, a late one too, whatever time it names.
        let due: ArrayVec<(Frame, usize, bool), CAPACITY> = self
            .pending
            .iter()
            .enumerate()
            .filter_map(|(index, p)| {
                let due = self.due(p)?;
                (due.frame.max(p.from) <= now).then_some((due.frame, index, due.passed))
            })
            .collect();
        if due.is_empty() {
            return false;
        }

        let mut queue: ArrayVec<Option<Pending>, CAPACITY> =
            self.pending.drain(..).map(Some).collect();
        let mut changed = false;
        for (frame, index, passed) in due {
            if let Some(pending) = queue[index].take() {
                self.late += u64::from(passed || frame < now);
                self.finished.push(FinishedCommand {
                    id: pending.id,
                    outcome: CommandOutcome::Applied { frame: now },
                });
                if matches!(pending.command, Command::Stop { .. }) {
                    self.cancel_plays(&mut queue[..index]);
                }
                if self.apply(pending.command, now) {
                    self.transport.count_change(now);
                    changed = true;
                }
            }
        }
        self.pending.extend(queue.into_iter().flatten());
        changed
    }

    /// Cancels the plays among `given_before`, the pending commands given before a stop.
    fn cancel_plays(&mut self, given_before: &mut [Option<Pending>]) {
        for slot in given_before {
            let is_play = |pending: &mut Pending| matches!(pending.command, Command::Play { .. });
            if let Some(play) = slot.take_if(is_play) {
                self.finished.push(FinishedCommand {
                    id: play.id,
                    outcome: CommandOutcome::Cancelled,
                });
            }
        }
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
