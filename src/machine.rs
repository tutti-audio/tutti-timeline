use crate::at::At;
use crate::command::{Command, CommandError, CommandId, CommandResult, FinishedCommand, StopMode};
use crate::loop_region::LoopTooShort;
use crate::transport::{Change, Locates, Playback, Position, Transport};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use arrayvec::ArrayVec;
use core::ops::Range;
use tutti_units::{Beat, Frame, Samples};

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

/// A transport that is in force no more, and the frame the next one took its place.
#[derive(Clone, Debug)]
struct Past {
    until: Frame,
    transport: Arc<Transport>,
}

/// A command that [`Machine::command`] accepted and queued.
#[derive(Clone, Copy, Debug)]
pub struct Queued<'a> {
    /// The number that [`Machine::finished`] names the command by.
    pub id: CommandId,
    /// The new snapshot to hand to your readers, or `None` if the command did not change it.
    pub transport: Option<&'a Transport>,
}

/// A command that was waiting in a [`Machine`], given back by [`Machine::cancel_if`].
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingCommand {
    /// The number [`Machine::command`] gave it.
    pub id: CommandId,
    /// The command.
    pub command: Command,
}

/// What [`Machine::cancel_if`] cancelled.
#[derive(Clone, Debug)]
pub struct Cancelled<'a> {
    /// The cancelled commands, in the order they were given.
    pub commands: Vec<WaitingCommand>,
    /// The new snapshot to hand to your readers, or `None` if cancelling did not change it.
    pub transport: Option<&'a Transport>,
}

/// The count that a snapshot has shown for the move a waiting command makes.
#[derive(Clone, Copy, Debug)]
struct Shown {
    id: CommandId,
    beat: Beat,
    locates: Locates,
}

/// Why a command is not accepted, whatever room the queue has.
enum Refusal {
    Invalid,
    PlayAtBeat,
    LoopTooShort(LoopTooShort),
}

impl Refusal {
    fn into_error(self, command: Command) -> CommandError {
        match self {
            Self::Invalid => CommandError::Invalid(command),
            Self::PlayAtBeat => CommandError::PlayAtBeat(command),
            Self::LoopTooShort(reason) => CommandError::LoopTooShort { command, reason },
        }
    }
}

/// Takes play, stop, seek, loop and tempo commands and applies each at its moment.
///
/// A `Machine` keeps the current [`Transport`] and a queue of [`Command`]s. You add to the queue
/// with [`command`](Self::command). As your audio is rendered, you call
/// [`advance`](Self::advance) with the number of frames done. A *frame* is one time step of
/// audio: 48 000 of them make a second at 48 kHz.
///
/// It has no clock and no thread, and does no input or output. Time passes only when you say so.
/// To follow a plugin host instead of giving commands, use
/// [`HostTransport`](crate::HostTransport).
///
/// # Examples
///
/// Press play, to take effect on the next bar:
///
/// ```
/// use tutti_timeline::tutti_music::MeterMap;
/// use tutti_timeline::tutti_tempo::TempoMap;
/// use tutti_timeline::tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
/// use tutti_timeline::{At, Command, Machine, Transport};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let block = Samples::new(512);
/// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
/// let mut machine = Machine::new(transport);
///
/// machine.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
/// assert_eq!(machine.deadline(), Some(Frame::new(96_000)));
///
/// let playing = machine.advance(Frame::new(96_000)).unwrap();
/// assert_eq!(playing.position_at(Frame::new(120_000)).beat, Beat::new(1.0));
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
///
/// # Sharing the snapshot
///
/// Both [`command`](Self::command) and [`advance`](Self::advance) return a new snapshot when
/// something changed. Hand it to whatever reads the song position.
///
/// The snapshot also lists the changes still to come. So a reader switches on the right frame by
/// itself, even if you call `advance` late. It reads them with [`Transport::at`].
///
/// # The two frames
///
/// Not every part of an audio program is at the same frame. Some effects delay their output, so
/// the code that feeds them has to work ahead.
///
/// [`command`](Self::command) takes the first frame that **no** reader has rendered yet. That is
/// the frames rendered, plus the output delay, plus whatever is rendered before readers get the
/// new snapshot. A change from that frame on reaches every reader in time.
///
/// [`advance`](Self::advance) takes the first frame that **not every** reader has rendered:
/// simply the frames rendered so far. The machine forgets everything before it.
///
/// # When a command takes effect
///
/// A command takes effect on the frame its [`At`] names. If that time had already passed, it
/// takes effect on the first frame it can, and [`late_commands`](Self::late_commands) counts it.
/// [`At::NextBlock`] is never late.
///
/// A time in beats, bars or grid lines is worked out again after each change. A tempo change
/// moves the frame of a waiting command, and so can a change of loop, position or meter.
///
/// A command at a beat waits while the transport is stopped, or while playback has not reached
/// it. A beat that playback is already past, and will not return to, is late.
///
/// Commands due on the same frame apply in the order you gave them. [`Command::Stop`] also
/// cancels the plays given before it that are still waiting.
///
/// A command that has not taken effect yet can be taken back with
/// [`cancel_if`](Self::cancel_if).
///
/// # Memory
///
/// Making a new snapshot allocates, so call a `Machine` from an ordinary thread and not from the
/// audio callback. Reading a snapshot does not allocate.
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
    /// The counts shown for the moves of waiting commands.
    shown: ArrayVec<Shown, CAPACITY>,
    /// The highest count of locates shown for any move.
    highest: u64,
    /// Those that ended in the last `advance`, which had at most `CAPACITY` pending.
    finished: ArrayVec<FinishedCommand, CAPACITY>,
    history_length: Samples,
    /// Oldest first.
    history: VecDeque<Past>,
    /// The first frame whose transport is still known.
    known_from: Frame,
    /// The newest frame the machine has been advanced to.
    reached: Frame,
}

impl Machine {
    /// The most commands that can wait at once.
    pub const CAPACITY: usize = CAPACITY;

    /// Creates a machine that starts from `transport`, with no commands waiting.
    ///
    /// Any changes queued in `transport` are dropped.
    ///
    /// # Examples
    ///
    /// A new machine has nothing to do:
    ///
    /// ```
    /// use tutti_timeline::{Machine, Transport};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let machine = Machine::new(transport);
    /// assert_eq!((machine.pending(), machine.deadline()), (0, None));
    /// ```
    #[must_use]
    pub fn new(mut transport: Transport) -> Self {
        let (clock, play_start) = match transport.playback() {
            Playback::Stopped { beat } => (Frame::ZERO, beat),
            Playback::Playing { since, from, .. } => (since, from),
        };
        // A new machine has nothing queued.
        transport.set_next(None);
        let highest = transport.locates().get();
        Self {
            transport,
            pending: ArrayVec::new(),
            clock,
            play_start,
            late: 0,
            next_id: CommandId::FIRST,
            shown: ArrayVec::new(),
            highest,
            finished: ArrayVec::new(),
            history_length: Samples::ZERO,
            history: VecDeque::new(),
            known_from: clock,
            reached: clock,
        }
    }

    /// Returns the current snapshot, with the changes still to come queued in it.
    ///
    /// It is the transport as of the last change that [`advance`](Self::advance) applied. To read a
    /// later frame, go through [`Transport::at`].
    ///
    /// # Examples
    ///
    /// The snapshot itself changes when its moment is applied, but it lists the change before that:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, PlayState, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let later = Frame::new(48_000);
    /// machine.command(Command::Play { at: At::Frame(later) }, Frame::ZERO)?;
    ///
    /// assert_eq!(machine.transport().position_at(later).state, PlayState::Stopped);
    /// assert_eq!(machine.transport().at(later).position_at(later).state, PlayState::Playing);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Returns how many commands are waiting.
    ///
    /// # Examples
    ///
    /// A command waits until `advance` reaches its frame:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::Frame(Frame::new(500)) }, Frame::ZERO)?;
    /// machine.advance(Frame::new(499));
    /// assert_eq!(machine.pending(), 1);
    /// machine.advance(Frame::new(500));
    /// assert_eq!(machine.pending(), 0);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Returns whether [`command`](Self::command) would accept `command` now, if the queue has
    /// room for it.
    ///
    /// A full queue is not reported. It is full when [`pending`](Self::pending) equals
    /// [`CAPACITY`](Self::CAPACITY).
    ///
    /// # Errors
    ///
    /// As [`command`](Self::command), with each error holding a clone of `command`, and never
    /// [`CommandError::Full`].
    ///
    /// # Examples
    ///
    /// Ask before giving up a command to the machine:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandError, Machine, Transport};
    /// use tutti_units::Beat;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let machine = Machine::new(transport);
    /// assert!(machine.check(&Command::Play { at: At::NextBar }).is_ok());
    ///
    /// let play = Command::Play { at: At::Beat(Beat::new(4.0)) };
    /// assert_eq!(machine.check(&play), Err(CommandError::PlayAtBeat(play.clone())));
    /// ```
    pub fn check(&self, command: &Command) -> Result<(), CommandError> {
        match self.refusal(command) {
            None => Ok(()),
            Some(refusal) => Err(refusal.into_error(command.clone())),
        }
    }

    /// Cancels the waiting commands that `predicate` returns `true` for, and gives them back.
    ///
    /// `from` is the first frame that no reader has rendered, as for
    /// [`command`](Self::command), and one before the last change is read as the frame of that
    /// change. A command that takes effect before `from` is past cancelling, and `predicate` is
    /// not asked about it. Nor is a play that a stop taking effect before `from` will cancel. The
    /// others are asked about in the order given.
    ///
    /// A cancelled command is never in [`finished`](Self::finished), so it never gets a
    /// [`CommandResult::Cancelled`], and never counts as [late](Self::late_commands). Its
    /// [`CommandId`] is not used again. The commands that stay take effect as if the cancelled
    /// ones had never been given, so none moves to before `from`.
    ///
    /// If `predicate` panics, nothing is cancelled.
    ///
    /// # Examples
    ///
    /// Take back the tempo changes that are still to come:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Bpm, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let map = TempoMap::constant(Bpm::new(90.0).unwrap());
    /// let change = Command::Tempo { map, at: At::Frame(Frame::new(1_000)) };
    /// let id = machine.command(change, Frame::ZERO)?.id;
    ///
    /// let cancelled = machine.cancel_if(Frame::ZERO, |_, command| {
    ///     matches!(command, Command::Tempo { .. })
    /// });
    /// assert_eq!(cancelled.commands[0].id, id);
    /// assert!(cancelled.transport.is_some());
    /// assert_eq!(machine.pending(), 0);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use = "the cancelled commands are lost, and readers keep the old snapshot"]
    pub fn cancel_if(
        &mut self,
        from: Frame,
        mut predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Cancelled<'_> {
        let from = from.max(self.clock);
        // What takes effect before `from` is found on a copy.
        let mut ahead = self.look_ahead();
        while let Some(frame) = ahead.deadline().filter(|frame| *frame < from) {
            ahead.step(frame);
        }
        // All are asked before any is cancelled, so a panic leaves the machine whole.
        let chosen: ArrayVec<bool, CAPACITY> = self
            .pending
            .iter()
            .map(|p| ahead.pending.iter().any(|a| a.id == p.id) && predicate(p.id, &p.command))
            .collect();
        let mut commands = Vec::new();
        for (pending, chosen) in core::mem::take(&mut self.pending).into_iter().zip(chosen) {
            if chosen {
                commands.push(WaitingCommand {
                    id: pending.id,
                    command: pending.command,
                });
            } else {
                self.pending.push(pending);
            }
        }
        let changed = !commands.is_empty() && self.restate();
        Cancelled {
            commands,
            transport: changed.then_some(&self.transport),
        }
    }

    /// Returns how many applied commands were late, since the machine was made.
    ///
    /// A command is late when its time passed before it could take effect. That includes a beat
    /// that playback was moved past while the command waited.
    ///
    /// # Examples
    ///
    /// A frame that has been rendered is late, and "right away" never is:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let now = Frame::new(1_000);
    /// machine.command(Command::Play { at: At::NextBlock }, now)?;
    /// machine.advance(now);
    /// assert_eq!(machine.late_commands(), 0);
    ///
    /// // Frame 10 is long gone: the stop happens now instead.
    /// let stop = Command::Stop { at: At::Frame(Frame::new(10)), mode: tutti_timeline::StopMode::Pause };
    /// machine.command(stop, now)?;
    /// machine.advance(now);
    /// assert_eq!(machine.late_commands(), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn late_commands(&self) -> u64 {
        self.late
    }

    /// Returns the commands that ended in the last call of [`advance`](Self::advance).
    ///
    /// They are in the order they ended. Read them after each `advance`: the next one forgets them.
    /// No command ends in any other call.
    ///
    /// # Examples
    ///
    /// A stop cancels a play that is still waiting for the next bar:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandResult, Machine, StopMode, Transport};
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
    /// let ends: Vec<_> = machine.finished().iter().map(|end| (end.id, end.result)).collect();
    /// assert_eq!(ends, [
    ///     (stop, CommandResult::Applied { frame: now }),
    ///     (play, CommandResult::Cancelled),
    /// ]);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn finished(&self) -> &[FinishedCommand] {
        &self.finished
    }

    /// Queues `command`, to take effect on frame `from` at the earliest.
    ///
    /// Returns the command's number, and the new snapshot if queuing it changed the snapshot.
    /// `from` is the first frame that no reader has rendered: see
    /// [the two frames](Self#the-two-frames). A `from` before the last change is read as the frame
    /// of that change.
    ///
    /// # Loops and tempo
    ///
    /// A loop must be at least as long as the largest block at every tempo it could meet. So a new
    /// loop is checked against the current tempo map and each waiting one. A new tempo map is
    /// checked against the current loop and each waiting one.
    ///
    /// This way a queued command cannot fail later. It also refuses some pairs that the order of
    /// the queue would never put together.
    ///
    /// # Errors
    ///
    /// Every [`CommandError`] gives the command back. Returns:
    ///
    /// - [`CommandError::Full`] if [`CAPACITY`](Self::CAPACITY) commands are waiting.
    /// - [`CommandError::Invalid`] if a beat or a grid length is not a usable number.
    /// - [`CommandError::PlayAtBeat`] if a play is timed at [`At::Beat`].
    /// - [`CommandError::LoopTooShort`] if a loop would be shorter than the largest block.
    ///
    /// # Examples
    ///
    /// A seek queued for a frame shows up in the snapshot at once:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandError, Machine, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let seek = Command::Seek { to: Beat::new(8.0), at: At::Frame(Frame::new(500)) };
    /// let queued = machine.command(seek, Frame::ZERO)?;
    ///
    /// let transport = queued.transport.unwrap();
    /// assert_eq!(transport.at(Frame::new(500)).position_at(Frame::new(500)).beat, Beat::new(8.0));
    /// assert_eq!(machine.pending(), 1);
    ///
    /// // A play cannot wait for a beat: a stopped song never reaches one.
    /// let play = Command::Play { at: At::Beat(Beat::new(4.0)) };
    /// let refused = machine.command(play.clone(), Frame::ZERO).unwrap_err();
    /// assert_eq!(refused, CommandError::PlayAtBeat(play));
    /// assert_eq!(machine.pending(), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn command(&mut self, command: Command, from: Frame) -> Result<Queued<'_>, CommandError> {
        if let Some(refusal) = self.refusal(&command) {
            return Err(refusal.into_error(command));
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

    /// Returns the frame of the next waiting command, if one has a frame.
    ///
    /// Returns `None` when nothing is waiting, or when what waits has no frame yet, such as a beat
    /// while the transport is stopped. A command already due gives the first frame it can take
    /// effect on.
    ///
    /// # Examples
    ///
    /// A beat has no frame while the song is stopped:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let seek = Command::Seek { to: Beat::ZERO, at: At::Beat(Beat::new(2.0)) };
    /// machine.command(seek, Frame::ZERO)?;
    /// assert_eq!((machine.pending(), machine.deadline()), (1, None));
    ///
    /// // Once the song plays, beat 2 is 48 000 frames in.
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// machine.advance(Frame::ZERO);
    /// assert_eq!(machine.deadline(), Some(Frame::new(48_000)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.pending
            .iter()
            .filter_map(|p| Some(self.due(p)?.frame.max(p.from)))
            .min()
    }

    /// Applies every command due at or before frame `now`, each on its own frame.
    ///
    /// Returns the new snapshot if the snapshot changed. `now` is the number of frames that every
    /// reader has rendered: see [the two frames](Self#the-two-frames).
    ///
    /// When you call this does not change what readers hear, because the snapshot already listed
    /// the changes. It does change what [`command`](Self::command) accepts. A command stays
    /// [waiting](Self::pending), and takes a place in the queue, until `advance` passes its frame.
    /// Until then its loop or tempo map is also checked against new ones.
    ///
    /// # Examples
    ///
    /// Nothing changes until the frame of a command is reached:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::Frame(Frame::new(500)) }, Frame::ZERO)?;
    /// assert!(machine.advance(Frame::new(499)).is_none());
    /// assert!(machine.advance(Frame::new(500)).is_some());
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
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
        self.reached = self.reached.max(now);
        self.forget_old();
        changed.then_some(&self.transport)
    }

    /// Returns the frame `command` would take effect on, if it were given now with `from`.
    ///
    /// What is waiting is taken into account: a beat is reached later after a queued seek, and
    /// a play that waits lets a stopped transport reach one at all. Nothing is queued or
    /// changed, and a full queue does not refuse it.
    ///
    /// Returns `Ok(None)` if nothing that is waiting ever brings it to take effect, such as a
    /// beat while playback is stopped. A command that takes effect as soon as it can gives
    /// `from`, however it is timed: [`At::NextBlock`], a frame or a beat that has passed, or a
    /// bar or grid line on `from`. A `from` before the newest change counts as that change's
    /// frame.
    ///
    /// # Errors
    ///
    /// Returns the error [`command`](Self::command) refuses it with, except
    /// [`CommandError::Full`].
    ///
    /// # Examples
    ///
    /// The next bar of a song in 4/4 at 120 BPM and 48 kHz:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Playback, StopMode, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let machine = Machine::new(transport.with_playback(playing)?);
    /// let stop = Command::Stop { at: At::NextBar, mode: StopMode::Stop };
    ///
    /// assert_eq!(machine.applies_at(&stop, Frame::ZERO)?, Some(Frame::ZERO));
    /// assert_eq!(machine.applies_at(&stop, Frame::new(512))?, Some(Frame::new(96_000)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn applies_at(
        &self,
        command: &Command,
        from: Frame,
    ) -> Result<Option<Frame>, CommandError> {
        self.check(command)?;
        let mut ahead = self.look_ahead();
        let mut new = Pending {
            id: self.next_id,
            command: command.clone(),
            from: from.max(self.clock),
        };
        loop {
            let due = ahead.due(&new).map(|due| due.frame.max(new.from));
            // What waits and is due first changes what the new command waits for.
            match ahead.deadline() {
                Some(next) if due.is_none_or(|due| next < due) => {
                    ahead.step(next);
                    new.from = new.from.max(next);
                }
                _ => return Ok(due),
            }
        }
    }

    /// Keeps what was playing for `length` frames behind the newest frame the machine has been
    /// advanced to.
    ///
    /// A machine keeps none until this is called: it answers only for the frames since its last
    /// change. A shorter length forgets what is older at once, and a longer one does not bring
    /// anything back. One transport is kept for each change in that time, so the memory follows
    /// the number of changes and not the length.
    pub fn set_history_length(&mut self, length: Samples) {
        // What is forgotten already stays so.
        self.known_from = self.oldest_frame();
        self.history_length = length;
        if length == Samples::ZERO {
            if let Some(past) = self.history.back() {
                self.known_from = self.known_from.max(past.until);
            }
            self.history.clear();
        }
        self.forget_old();
    }

    /// Returns the length given to [`set_history_length`](Self::set_history_length), zero at
    /// first.
    #[must_use]
    pub fn history_length(&self) -> Samples {
        self.history_length
    }

    /// Returns the transport that was, is or will be in force on `frame`.
    ///
    /// [`transport`](Self::transport) answers only from its last change on: for an earlier
    /// frame it claims that what is in force now was in force then. This returns what really
    /// was, or `None` if `frame` is older than the history reaches.
    ///
    /// A device plays a block some time after it is rendered, so what is heard now was played
    /// by a transport that may be gone. Ask this to show the position, or to place what comes
    /// in from a keyboard.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, PlayState, StopMode, Transport};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    /// machine.set_history_length(Samples::new(48_000));
    ///
    /// let _ = machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// machine.advance(Frame::ZERO);
    /// let stop = Command::Stop { at: At::NextBlock, mode: StopMode::Stop };
    /// let _ = machine.command(stop, Frame::new(1_000))?;
    /// machine.advance(Frame::new(1_000));
    ///
    /// let then = machine.position_at(Frame::new(500)).unwrap();
    /// assert_eq!(then.state, PlayState::Playing);
    /// let now = machine.position_at(Frame::new(1_500)).unwrap();
    /// assert_eq!(now.state, PlayState::Stopped);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn transport_at(&self, frame: Frame) -> Option<&Transport> {
        if frame < self.oldest_frame() {
            return None;
        }
        let past = self.history.iter().find(|past| frame < past.until);
        Some(past.map_or_else(|| self.transport.at(frame), |past| &past.transport))
    }

    /// Returns the position on `frame`, from the transport of
    /// [`transport_at`](Self::transport_at), or `None` if `frame` is older than the history
    /// reaches.
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Option<Position> {
        self.transport_at(frame)
            .map(|transport| transport.position_at(frame))
    }

    /// Returns `frames` cut where one transport takes the place of another, with the transport
    /// of each piece, as [`Transport::spans`] does, the history included.
    ///
    /// Frames older than the history reaches are left out.
    pub fn spans(&self, frames: Range<Frame>) -> impl Iterator<Item = (Range<Frame>, &Transport)> {
        let end = frames.end;
        let first = frames.start.max(self.oldest_frame());
        let mut start = first;
        let past = self.history.iter().filter_map(move |past| {
            let from = start;
            let until = past.until.min(end);
            (from < until).then(|| {
                start = until;
                (from..until, &*past.transport)
            })
        });
        let newest = self.history.back().map_or(Frame::ZERO, |past| past.until);
        past.chain(self.transport.spans(first.max(newest)..end))
    }

    /// Applies what is due on `frame`, the [`deadline`](Self::deadline), and says whether the
    /// snapshot changed.
    fn step(&mut self, frame: Frame) -> bool {
        let before = (self.history_length > Samples::ZERO).then(|| self.transport.clone());
        let changed = self.apply_due(frame);
        if changed {
            self.record(before, frame);
        }
        self.clock = frame;
        for pending in &mut self.pending {
            pending.from = pending.from.max(frame);
        }
        changed
    }

    /// Keeps `before`, which was in force until `until`. Without a history only the frame is
    /// kept, so that no earlier one is answered for.
    fn record(&mut self, before: Option<Transport>, until: Frame) {
        let Some(mut transport) = before else {
            self.known_from = until;
            return;
        };
        // One replaced on the frame it came into force was never in force.
        if self.history.back().is_some_and(|past| past.until >= until) {
            return;
        }
        transport.set_next(None);
        self.history.push_back(Past {
            until,
            transport: Arc::new(transport),
        });
    }

    /// The first frame the history reaches back to.
    fn oldest_frame(&self) -> Frame {
        if self.history_length == Samples::ZERO {
            return self.known_from;
        }
        let length = self.history_length.get() as u64;
        let kept = self.reached.get().saturating_sub(length);
        self.known_from.max(Frame::new(kept))
    }

    fn forget_old(&mut self) {
        let oldest = self.oldest_frame();
        while self
            .history
            .front()
            .is_some_and(|past| past.until <= oldest)
        {
            self.history.pop_front();
        }
    }

    /// Returns a copy to try what is waiting on: nothing ends on it here, and it keeps no
    /// history.
    fn look_ahead(&self) -> Self {
        let mut ahead = self.clone();
        ahead.transport.set_next(None);
        ahead.finished.clear();
        ahead.history_length = Samples::ZERO;
        ahead.history.clear();
        ahead
    }

    /// Puts the queued changes in the snapshot, and says whether that changed it.
    fn restate(&mut self) -> bool {
        // The queue is applied on a copy: a change can move, or make due, the ones after it.
        let mut ahead = self.look_ahead();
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
        // What this snapshot shows is remembered, for the commands still waiting.
        self.highest = ahead.highest;
        self.shown = ahead.shown;
        let pending = &self.pending;
        self.shown
            .retain(|shown| pending.iter().any(|p| p.id == shown.id));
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
                    result: CommandResult::Applied { frame: now },
                });
                if matches!(pending.command, Command::Stop { .. }) {
                    self.cancel_plays(&mut queue[..index]);
                }
                let locates = self.transport.locates();
                if self.apply(pending.command, now) {
                    self.transport.count_change(now);
                    changed = true;
                }
                if self.transport.locates() != locates {
                    self.number(pending.id, locates);
                }
            }
        }
        self.pending.extend(queue.into_iter().flatten());
        changed
    }

    /// Numbers the move that command `id` just made, where the count was `before`.
    ///
    /// The count it was shown with stays, if it is shown for the same move and the counts still
    /// grow. If not, it takes a count that no snapshot has shown.
    fn number(&mut self, id: CommandId, before: Locates) {
        let beat = match self.transport.playback() {
            Playback::Stopped { beat } => beat,
            Playback::Playing { from, .. } => from,
        };
        let place = self.shown.iter().position(|shown| shown.id == id);
        let kept = place.map(|place| self.shown.swap_remove(place));
        let locates = kept
            .filter(|shown| shown.beat == beat)
            .map(|shown| shown.locates)
            .filter(|locates| locates.get() > before.get())
            .unwrap_or_else(|| Locates::new(self.highest.saturating_add(1)));
        self.highest = self.highest.max(locates.get());
        // There is one for each waiting command at most.
        self.shown.push(Shown { id, beat, locates });
        self.transport.number_locate(locates);
    }

    /// Cancels the plays among `given_before`, the pending commands given before a stop.
    fn cancel_plays(&mut self, given_before: &mut [Option<Pending>]) {
        for slot in given_before {
            let is_play = |pending: &mut Pending| matches!(pending.command, Command::Play { .. });
            if let Some(play) = slot.take_if(is_play) {
                self.finished.push(FinishedCommand {
                    id: play.id,
                    result: CommandResult::Cancelled,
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

    fn refusal(&self, command: &Command) -> Option<Refusal> {
        let seek_is_valid = !matches!(command, Command::Seek { to, .. } if !to.get().is_finite());
        if !command.at().is_valid() || !seek_is_valid {
            return Some(Refusal::Invalid);
        }
        if matches!(
            command,
            Command::Play {
                at: At::Beat(_),
                ..
            }
        ) {
            return Some(Refusal::PlayAtBeat);
        }
        self.check_loops(command).err().map(Refusal::LoopTooShort)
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
