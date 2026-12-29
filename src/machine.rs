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
    /// Held back by [`Machine::hold`]: it has no frame until it is let go.
    is_held: bool,
}

/// When a pending command is due under the snapshot in force.
#[derive(Clone, Copy)]
struct Due {
    frame: Frame,
    /// The time it names passed before it could be resolved to a frame.
    passed: bool,
}

/// What was in force before what is in force now. It is no part of what a command is tried on.
#[derive(Clone, Debug)]
struct History {
    length: Samples,
    /// Oldest first.
    past: VecDeque<Past>,
    /// The first frame whose transport is still known.
    known_from: Frame,
}

impl History {
    fn new(known_from: Frame) -> Self {
        Self {
            length: Samples::ZERO,
            past: VecDeque::new(),
            known_from,
        }
    }

    /// Returns the first frame the history reaches back to, at `now`.
    fn oldest_frame(&self, now: Frame) -> Frame {
        if self.length == Samples::ZERO {
            return self.known_from;
        }
        let kept = now.get().saturating_sub(self.length.get() as u64);
        self.known_from.max(Frame::new(kept))
    }

    /// Returns how many of the transports kept were replaced on `frame` or before it.
    fn replaced_by(&self, frame: Frame) -> usize {
        self.past.partition_point(|past| past.until <= frame)
    }

    fn forget_old(&mut self, now: Frame) {
        let oldest = self.oldest_frame(now);
        while self.past.front().is_some_and(|past| past.until <= oldest) {
            self.past.pop_front();
        }
    }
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

/// The commands a [`Machine`] holds back, from [`Machine::hold`].
///
/// [`release`](Self::release) lets them go at the frame you give.
///
/// Dropping this puts each back as it was. Your readers then still have the snapshot without
/// them, so give them [`Machine::transport`] again. If the change you held them for failed after
/// frames were rendered, do not drop it: a command put back may be on one of those frames.
/// Release at the first frame no reader has computed by then, plus the latency still in force.
///
/// If this is leaked, as by [`mem::forget`](core::mem::forget), the commands stay held until the
/// next [`Machine::advance`], which lets them go at its frame. A command given meanwhile does not
/// wait for them, so it can take effect before one of them.
///
/// See [`Machine::hold`] for an example.
#[derive(Debug)]
#[must_use = "dropping it puts the commands back at once"]
pub struct HeldCommands<'a> {
    /// Taken by [`release`](Self::release) only, which consumes this.
    machine: Option<&'a mut Machine>,
}

impl<'a> HeldCommands<'a> {
    /// Returns the machine's snapshot, with the held commands not in it.
    ///
    /// See [`Machine::hold`] for an example.
    #[must_use]
    #[expect(
        clippy::missing_panics_doc,
        reason = "`release` alone takes the machine, and consumes `self`"
    )]
    pub fn transport(&self) -> &Transport {
        let machine = self.machine.as_deref();
        &machine.expect("only `release` takes the machine").transport
    }

    /// Lets the held commands go, none to take effect before frame `from`. Nor does one take
    /// effect before the frame [`hold`](Machine::hold) was given, however early `from` is.
    ///
    /// Each then does what it would have done had it been given with that frame. Commands that
    /// come to the same frame apply in the order you gave them.
    ///
    /// Returns the new snapshot to hand to your readers, or `None` if it is the one
    /// [`transport`](Self::transport) gave.
    ///
    /// See [`Machine::hold`] for an example.
    pub fn release(mut self, from: Frame) -> Option<&'a Transport> {
        let machine = self.machine.take()?;
        // A held command takes effect on the frame it was held from or later as it is, so an
        // earlier `from` moves it nowhere.
        let changed = machine.release_held(Some(from));
        changed.then_some(&machine.transport)
    }
}

impl Drop for HeldCommands<'_> {
    fn drop(&mut self) {
        if let Some(machine) = self.machine.take() {
            machine.release_held(None);
        }
    }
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
/// simply the frames rendered so far. What played before it does not change any more. The
/// machine forgets it too, except for the [history](Self::set_history_length) it is told to keep.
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
/// No command takes effect before the frame that was given with one before it, so commands for the
/// next block take effect in the order given: see *Order* under [`command`](Self::command).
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
    /// The frame of the last change, or of the last `advance` if that is later.
    clock: Frame,
    /// No command is given an earlier frame than this one, which never goes back: the latest that
    /// a command was given or let go with.
    no_command_before: Frame,
    play_start: Beat,
    late: u64,
    /// The number of the next command.
    next_id: CommandId,
    /// The numbers of the last tempo and loop commands accepted.
    latest_tempo: Option<CommandId>,
    latest_loop: Option<CommandId>,
    /// The counts shown for the moves of waiting commands.
    shown: ArrayVec<Shown, CAPACITY>,
    /// The highest count of locates shown for any move.
    highest: u64,
    /// Those that ended in the last `advance`, which had at most `CAPACITY` pending.
    finished: ArrayVec<FinishedCommand, CAPACITY>,
    history: History,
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
            no_command_before: clock,
            play_start,
            late: 0,
            next_id: CommandId::FIRST,
            latest_tempo: None,
            latest_loop: None,
            shown: ArrayVec::new(),
            highest,
            finished: ArrayVec::new(),
            history: History::new(clock),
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

    /// Returns whether the command with the number `id` still waits.
    ///
    /// `id` is one that [`command`](Self::command) of this machine returned; another machine's
    /// numbers mean nothing here. A refused command has no number.
    ///
    /// - A command that waits for its frame or beat waits, also after that frame was rendered,
    ///   until [`advance`](Self::advance) applies it. From then on the answer is `false`.
    /// - One that [`cancel_if`](Self::cancel_if) or
    ///   [`cancel_undoing_if`](Self::cancel_undoing_if) took back does not wait, at once.
    /// - A play that a waiting stop is going to cancel waits until the `advance` that applies the
    ///   stop. It is then in [`finished`](Self::finished) as cancelled.
    ///
    /// It does not allocate, and looks at [`CAPACITY`](Self::CAPACITY) commands at most.
    ///
    /// # Examples
    ///
    /// A command waits until the machine is advanced to its frame:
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
    /// let play = Command::Play { at: At::Frame(Frame::new(500)) };
    /// let id = machine.command(play, Frame::ZERO)?.id;
    /// assert!(machine.is_waiting(id));
    /// machine.advance(Frame::new(500));
    /// assert!(!machine.is_waiting(id));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn is_waiting(&self, id: CommandId) -> bool {
        self.pending.iter().any(|pending| pending.id == id)
    }

    /// Returns the frame the waiting command with the number `id` takes effect on if nothing else
    /// is given, taken back or held.
    ///
    /// It is the frame that [`finished`](Self::finished) will then report. It takes the commands
    /// that come before this one into account, so it is also right for one timed at a beat that a
    /// tempo change or a seek waits in front of.
    ///
    /// Returns `None` if
    ///
    /// - the command no longer [waits](Self::is_waiting): it was applied or cancelled, or `id` is
    ///   the number of none;
    /// - a waiting stop is going to cancel it;
    /// - nothing that waits brings it to a frame: it waits for a beat in a stopped song, or for a
    ///   beat, bar or grid line that a loop keeps the song from reaching.
    ///
    /// Ask again after [`command`](Self::command), [`hold`](Self::hold),
    /// [`cancel_if`](Self::cancel_if) and the other calls that change what waits: each can move
    /// the frame. That of a command timed at a beat, bar or grid line moves with the tempo, the
    /// meter, the loop and the position of the song.
    ///
    /// It works through the waiting commands on a copy of the machine that leaves its history
    /// behind. The copy may allocate, so call it from an ordinary thread.
    ///
    /// # Examples
    ///
    /// A command for beat 2 comes sooner once a faster tempo waits in front of it:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let mut machine = Machine::new(transport.with_playback(playing)?);
    ///
    /// let seek = Command::Seek { to: Beat::ZERO, at: At::Beat(Beat::new(2.0)) };
    /// let id = machine.command(seek, Frame::ZERO)?.id;
    /// // At 120 beats a minute, beat 2 is one second on.
    /// assert_eq!(machine.command_frame(id), Some(Frame::new(48_000)));
    ///
    /// let map = TempoMap::constant(Bpm::new(240.0).unwrap());
    /// machine.command(Command::Tempo { map, at: At::NextBlock }, Frame::ZERO)?;
    /// assert_eq!(machine.command_frame(id), Some(Frame::new(24_000)));
    ///
    /// machine.advance(Frame::new(24_000));
    /// assert_eq!(machine.command_frame(id), None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn command_frame(&self, id: CommandId) -> Option<Frame> {
        if !self.is_waiting(id) {
            return None;
        }
        let mut ahead = self.look_ahead();
        while ahead.is_waiting(id) {
            let frame = ahead.deadline()?;
            ahead.step(frame);
        }
        ahead
            .finished
            .iter()
            .find_map(|finished| match finished.result {
                CommandResult::Applied { frame } if finished.id == id => Some(frame),
                _ => None,
            })
    }

    /// Returns the number of the tempo command given last, or `None` if this machine was given
    /// none.
    ///
    /// It is the last one that [`command`](Self::command) accepted, whatever became of it: it can
    /// still wait, have been applied, or have been cancelled. A refused command does not change
    /// the answer. A tempo that the machine started with is no command.
    ///
    /// Use it to tell whether a tempo command that still waits is the newest one. A newer one can
    /// have been applied already, when the older one waits for a later beat.
    /// [`is_waiting`](Self::is_waiting) tells which of the two this one is. It does not allocate.
    ///
    /// # Examples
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
    /// let tempo = |bpm, at| Command::Tempo { map: TempoMap::constant(Bpm::new(bpm).unwrap()), at };
    /// let later = machine.command(tempo(60.0, At::Frame(Frame::new(9_000))), Frame::ZERO)?.id;
    /// let sooner = machine.command(tempo(90.0, At::NextBlock), Frame::ZERO)?.id;
    /// machine.advance(Frame::ZERO);
    ///
    /// // The one that still waits was given before the one in force.
    /// assert!(machine.is_waiting(later));
    /// assert_eq!(machine.latest_tempo_command(), Some(sooner));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn latest_tempo_command(&self) -> Option<CommandId> {
        self.latest_tempo
    }

    /// Returns the number of the loop command given last, or `None` if this machine was given
    /// none.
    ///
    /// It is the last one that [`command`](Self::command) accepted, whatever became of it: it can
    /// still wait, have been applied, or have been cancelled. A refused command does not change
    /// the answer. A loop that the machine started with is no command.
    ///
    /// Use it to tell whether a loop command that still waits is the newest one. A newer one can
    /// have been applied already, when the older one waits for a later beat.
    /// [`is_waiting`](Self::is_waiting) tells which of the two this one is. It does not allocate.
    ///
    /// # Examples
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
    /// assert_eq!(machine.latest_loop_command(), None);
    /// let clear = Command::Loop { region: None, at: At::NextBlock };
    /// let id = machine.command(clear, Frame::ZERO)?.id;
    /// machine.advance(Frame::ZERO);
    /// assert_eq!(machine.latest_loop_command(), Some(id));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn latest_loop_command(&self) -> Option<CommandId> {
        self.latest_loop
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
    /// [`command`](Self::command), and one before the newest frame advanced to counts as that
    /// frame. A command that takes effect before `from` is past cancelling, and `predicate` is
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
        predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Cancelled<'_> {
        let from = from.max(self.clock);
        // What takes effect before `from` is found on a copy.
        let chosen = self.choose(&self.ahead_to(from), predicate);
        self.remove(chosen)
    }

    /// Cancels the waiting commands that would undo `command`, which is about to be given, and
    /// gives them back.
    ///
    /// Call it before [`command`](Self::command), with the same `from`, when commands come from
    /// two places and one of them must not take back what the other asks for. `predicate` says
    /// which waiting commands may be cancelled, such as those of the other place.
    ///
    /// Only what would take effect after `command` is cancelled. What is due on the same frame
    /// anyway applies first and cannot undo it, so it stays, with whatever `command` needs it
    /// for: a stop at a beat takes effect at once by way of a play that is due with it.
    ///
    /// Nothing is cancelled unless `command` would take effect on the first frame it can, which
    /// is `from` or a later one that it gets by *Order* under [`command`](Self::command): one timed
    /// for later was timed with what waits in view. Nor is anything if `command` would be refused.
    /// A full queue does not stop it, as cancelling makes room.
    ///
    /// # Which commands undo which?
    ///
    /// | `command` | is undone by a waiting |
    /// | --- | --- |
    /// | play | stop |
    /// | stop | play, seek |
    /// | seek | seek |
    /// | loop, tempo, meter | one of its own kind |
    ///
    /// A seek undoes a stop because it moves the song from where the stop left it. No stop undoes a
    /// seek, although one with [`StopMode::Stop`] moves the song to the start: without it the song
    /// would play on.
    ///
    /// # Examples
    ///
    /// A stop waits for the next bar, and play is pressed before it:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, StopMode, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// machine.advance(Frame::ZERO);
    /// let stop = Command::Stop { at: At::NextBar, mode: StopMode::Stop };
    /// machine.command(stop.clone(), Frame::new(1_000))?;
    ///
    /// let play = Command::Play { at: At::NextBlock };
    /// let taken_back = machine.cancel_undoing_if(&play, Frame::new(2_000), |_, _| true);
    /// assert_eq!(taken_back.commands[0].command, stop);
    /// machine.command(play, Frame::new(2_000))?;
    /// assert_eq!(machine.pending(), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use = "the cancelled commands are lost, and readers keep the old snapshot"]
    pub fn cancel_undoing_if(
        &mut self,
        command: &Command,
        from: Frame,
        mut predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Cancelled<'_> {
        if !self.is_due_at_once(command, from) {
            return Cancelled {
                commands: Vec::new(),
                transport: None,
            };
        }
        let from = self.earliest_frame(from);
        // What takes effect on `from` without the command does so before it, and cannot undo it.
        // It is also all the command can have been waiting for, as a beat does for a play.
        let after = self.ahead_to(Frame::new(from.get().saturating_add(1)));
        let chosen = self.choose(&after, |id, waiting| {
            command.is_undone_by(waiting) && predicate(id, waiting)
        });
        self.remove(chosen)
    }

    /// Holds back every waiting command that takes effect on `reached` or later, until the
    /// returned value lets it go.
    ///
    /// `reached` is the first frame that no reader has computed or is computing. What takes
    /// effect before it stays, whether [`advance`](Self::advance) has passed it or not: a reader
    /// may have played it. A held command is on no snapshot, so no reader starts it. A command
    /// with no frame yet, such as a beat while stopped, is held too.
    ///
    /// What is due on `reached` itself is held, unless an [`advance`](Self::advance) has applied it
    /// already: it applies what is due on the frame it is given. A `reached` before the last
    /// advance counts as the frame of that advance.
    ///
    /// Use it when the first frame a command can take effect on is about to move on by an amount
    /// you do not yet know, as when the latency of an audio graph grows. Give readers
    /// [`HeldCommands::transport`], make the change, and [release](HeldCommands::release) the
    /// commands at the new first frame.
    ///
    /// # Examples
    ///
    /// A play that waited for frame 0 starts at frame 600:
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
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// let state = |transport: &Transport, frame: u64| {
    ///     let frame = Frame::new(frame);
    ///     transport.at(frame).position_at(frame).state
    /// };
    ///
    /// let held = machine.hold(Frame::ZERO);
    /// assert_eq!(state(held.transport(), 1_000), PlayState::Stopped);
    /// assert!(held.release(Frame::new(600)).is_some()); // hand it to your readers
    ///
    /// assert_eq!(state(machine.transport(), 599), PlayState::Stopped);
    /// assert_eq!(state(machine.transport(), 600), PlayState::Playing);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn hold(&mut self, reached: Frame) -> HeldCommands<'_> {
        let reached = reached.max(self.clock);
        // What is still waiting once all before `reached` has been applied to a copy.
        let ahead = self.ahead_to(reached);
        let mut is_any = false;
        for pending in &mut self.pending {
            // One that a forgotten guard held stays held.
            pending.is_held |= ahead.pending.iter().any(|left| left.id == pending.id);
            is_any |= pending.is_held;
        }
        if is_any {
            self.restate();
        }
        HeldCommands {
            machine: Some(self),
        }
    }

    /// Lets the held commands go, none to take effect before `from`, if one is given. Returns
    /// whether the snapshot changed.
    fn release_held(&mut self, from: Option<Frame>) -> bool {
        let mut is_any = false;
        for pending in &mut self.pending {
            if pending.is_held {
                pending.is_held = false;
                if let Some(from) = from {
                    pending.from = pending.from.max(from);
                    self.no_command_before = self.no_command_before.max(pending.from);
                }
                is_any = true;
            }
        }
        is_any && self.restate()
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
    /// [the two frames](Self#the-two-frames). A `from` before the newest frame
    /// advanced to counts as that frame: what was before it does not change.
    ///
    /// # Order
    ///
    /// Nor does a command take effect before the frame that was given with a command before it: an
    /// earlier `from` counts as that one. So two commands for [`At::NextBlock`] take effect in the
    /// order given, also when `from` goes down between them, as when the latency of an audio graph
    /// drops. The frame of a command that was applied or cancelled still counts, and so does the
    /// frame that a command was [let go](HeldCommands::release) at. That of a refused command does
    /// not. [`cancel_if`](Self::cancel_if) asks only what readers have computed, so it takes
    /// `from` as you give it.
    ///
    /// `from` is the earliest frame, not the one a command waits for: a seek at the next bar, or a
    /// beat that the song never reaches, delays no stop for the next block.
    ///
    /// Code that corrects the song on its own, such as a follower of another device, is under the
    /// same rule. Its command takes effect after the `from` it gives, if an earlier command was
    /// given a later one. A position that it worked out for `from` is then behind by the
    /// difference. [`command_frame`](Self::command_frame) returns the frame that applies.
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
        let from = self.earliest_frame(from);
        let id = self.next_id;
        let is_tempo = matches!(command, Command::Tempo { .. });
        let is_loop = matches!(command, Command::Loop { .. });
        self.pending
            .try_push(Pending {
                id,
                command,
                from,
                is_held: false,
            })
            .map_err(|full| CommandError::Full(full.element().command))?;
        self.next_id = id.next();
        self.no_command_before = from;
        if is_tempo {
            self.latest_tempo = Some(id);
        }
        if is_loop {
            self.latest_loop = Some(id);
        }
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
        // Nothing else runs while a `HeldCommands` has the machine, so a command that is still
        // held was held by one that was forgotten. It cannot take effect before `now` any more.
        let mut changed = self.release_held(Some(now));
        let queued = self.pending.len();
        // Each step applies a command, so there are at most CAPACITY.
        while let Some(frame) = self.deadline().filter(|frame| *frame <= now) {
            changed |= self.step(frame);
        }
        // With the queue as it was, what is queued after the snapshot is as it was.
        if self.pending.len() != queued {
            changed |= self.restate();
        }
        // `now` is behind every reader from here on. What waits is all due after it, and what is
        // given from here on counts from it at the earliest.
        self.clock = self.clock.max(now);
        self.history.forget_old(self.clock);
        changed.then_some(&self.transport)
    }

    /// Keeps what was playing for `length` frames behind the newest frame the machine has been
    /// advanced to.
    ///
    /// A machine keeps none until this is called: it answers only for the frames since its last
    /// change. A shorter length forgets what is older at once, and a longer one does not bring
    /// anything back.
    ///
    /// # Examples
    ///
    /// Keep a second at 48 kHz, which is more than a sound card is behind:
    ///
    /// ```
    /// use tutti_timeline::{Machine, Transport};
    /// use tutti_units::{Frame, Samples};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.set_history_length(Samples::new(48_000));
    /// machine.advance(Frame::new(96_000));
    ///
    /// assert!(machine.transport_at(Frame::new(48_000)).is_some());
    /// assert!(machine.transport_at(Frame::new(47_999)).is_none());
    /// ```
    ///
    /// # What does a long history cost?
    ///
    /// Memory for each change made within the length, and nothing for the length itself: one
    /// [`Transport`], a few hundred bytes, which shares its tempo and meter maps with those
    /// made from it. A program that changes the tempo on every block of 512 frames makes some
    /// 6 000 changes a minute, a few megabytes. Looking a frame up takes the logarithm of the
    /// number of changes, and commands and [`advance`](Self::advance) do not look at the
    /// history but to drop what is too old.
    pub fn set_history_length(&mut self, length: Samples) {
        // What is forgotten already stays so.
        let history = &mut self.history;
        history.known_from = history.oldest_frame(self.clock);
        history.length = length;
        if length == Samples::ZERO {
            if let Some(past) = history.past.back() {
                history.known_from = history.known_from.max(past.until);
            }
            history.past.clear();
        }
        history.forget_old(self.clock);
    }

    /// Returns the length given to [`set_history_length`](Self::set_history_length), zero at
    /// first.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::{Machine, Transport};
    /// use tutti_units::Samples;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// assert_eq!(machine.history_length(), Samples::ZERO);
    /// machine.set_history_length(Samples::new(48_000));
    /// assert_eq!(machine.history_length(), Samples::new(48_000));
    /// ```
    #[must_use]
    pub fn history_length(&self) -> Samples {
        self.history.length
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
        if frame < self.history.oldest_frame(self.clock) {
            return None;
        }
        let past = self.history.past.get(self.history.replaced_by(frame));
        Some(past.map_or_else(|| self.transport.at(frame), |past| &past.transport))
    }

    /// Returns the position on `frame`, from the transport of
    /// [`transport_at`](Self::transport_at), or `None` if `frame` is older than the history
    /// reaches.
    ///
    /// # Examples
    ///
    /// The beat that is heard by a sound card half a second behind, at 120 BPM and 48 kHz:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Frame, Samples};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    /// machine.set_history_length(Samples::new(48_000));
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// machine.advance(Frame::new(72_000));
    ///
    /// let heard = machine.position_at(Frame::new(48_000)).unwrap();
    /// assert_eq!(heard.beat, Beat::new(2.0));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Option<Position> {
        self.transport_at(frame)
            .map(|transport| transport.position_at(frame))
    }

    /// Returns `frames` cut where one transport takes the place of another, with the transport
    /// of each piece, as [`Transport::spans`] does, the history included.
    ///
    /// Frames older than the history reaches are left out: the first piece then starts after
    /// `frames` does.
    ///
    /// # Examples
    ///
    /// What played around a stop that has been applied:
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
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// let stop = Command::Stop { at: At::Frame(Frame::new(1_000)), mode: StopMode::Stop };
    /// machine.command(stop, Frame::ZERO)?;
    /// machine.advance(Frame::new(2_000));
    ///
    /// let pieces: Vec<_> = machine
    ///     .spans(Frame::new(500)..Frame::new(1_500))
    ///     .map(|(frames, transport)| {
    ///         let state = transport.position_at(frames.start).state;
    ///         (frames.start.get(), frames.end.get(), state)
    ///     })
    ///     .collect();
    /// assert_eq!(
    ///     pieces,
    ///     [(500, 1_000, PlayState::Playing), (1_000, 1_500, PlayState::Stopped)],
    /// );
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn spans(&self, frames: Range<Frame>) -> impl Iterator<Item = (Range<Frame>, &Transport)> {
        let end = frames.end;
        let first = frames.start.max(self.history.oldest_frame(self.clock));
        let mut start = first;
        let past = self.history.past.range(self.history.replaced_by(first)..);
        let past = past.map_while(move |past| {
            let from = start;
            let until = past.until.min(end);
            (from < until).then(|| {
                start = until;
                (from..until, &*past.transport)
            })
        });
        let newest = self
            .history
            .past
            .back()
            .map_or(Frame::ZERO, |past| past.until);
        past.chain(self.transport.spans(first.max(newest)..end))
    }

    /// Applies what is due on `frame`, the [`deadline`](Self::deadline), and says whether the
    /// snapshot changed.
    fn step(&mut self, frame: Frame) -> bool {
        let before = (self.history.length > Samples::ZERO).then(|| self.transport.clone());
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

    /// Returns a copy to try what is waiting on: nothing ends on it here, and it keeps no
    /// history.
    fn look_ahead(&self) -> Self {
        let mut transport = self.transport.clone();
        transport.set_next(None);
        Self {
            transport,
            pending: self.pending.clone(),
            clock: self.clock,
            no_command_before: self.no_command_before,
            play_start: self.play_start,
            late: self.late,
            next_id: self.next_id,
            latest_tempo: self.latest_tempo,
            latest_loop: self.latest_loop,
            shown: self.shown.clone(),
            highest: self.highest,
            finished: ArrayVec::new(),
            history: History::new(self.history.known_from),
        }
    }

    /// Returns, for each waiting command, whether it is still waiting in `ahead` and
    /// `predicate` chooses it.
    fn choose(
        &self,
        ahead: &Self,
        mut predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> ArrayVec<bool, CAPACITY> {
        self.pending
            .iter()
            .map(|p| ahead.pending.iter().any(|a| a.id == p.id) && predicate(p.id, &p.command))
            .collect()
    }

    /// Takes the chosen commands out of the queue.
    fn remove(&mut self, chosen: ArrayVec<bool, CAPACITY>) -> Cancelled<'_> {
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

    /// Returns the earliest frame that a command given now with `from` can take effect on.
    fn earliest_frame(&self, from: Frame) -> Frame {
        from.max(self.clock).max(self.no_command_before)
    }

    /// Returns a copy with all that takes effect before `from` applied.
    fn ahead_to(&self, from: Frame) -> Self {
        let mut ahead = self.look_ahead();
        while let Some(frame) = ahead.deadline().filter(|frame| *frame < from) {
            ahead.step(frame);
        }
        ahead
    }

    /// Returns whether `command`, given with `from`, would be accepted and take effect on the
    /// first frame it can.
    fn is_due_at_once(&self, command: &Command, from: Frame) -> bool {
        if self.refusal(command).is_some() {
            return false;
        }
        let from = self.earliest_frame(from);
        let new = Pending {
            id: self.next_id,
            command: command.clone(),
            from,
            is_held: false,
        };
        let mut ahead = self.ahead_to(from);
        // What is due on `from` itself can bring the new command to it too.
        loop {
            if ahead.due(&new).is_some_and(|due| due.frame <= from) {
                return true;
            }
            match ahead.deadline() {
                Some(frame) if frame <= from => ahead.step(frame),
                _ => return false,
            };
        }
    }

    /// Keeps `before`, which was in force until `until`. Without a history only the frame is
    /// kept, so that no earlier one is answered for.
    fn record(&mut self, before: Option<Transport>, until: Frame) {
        let history = &mut self.history;
        let Some(mut transport) = before else {
            history.known_from = until;
            return;
        };
        // One replaced on the frame it came into force was never in force.
        if history.past.back().is_some_and(|past| past.until >= until) {
            return;
        }
        transport.set_next(None);
        history.past.push_back(Past {
            until,
            transport: Arc::new(transport),
        });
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
        if pending.is_held {
            return None;
        }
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
