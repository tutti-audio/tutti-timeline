mod past;
mod plan;
#[cfg(test)]
mod tests;

use crate::at::At;
use crate::command::{Command, CommandError, CommandId, CommandResult, FinishedCommand};
use crate::loop_region::LoopTooShort;
use crate::transport::{Playback, Position, Transport};
use alloc::sync::Arc;
use alloc::vec::Vec;
use arrayvec::ArrayVec;
use core::ops::Range;
use past::Past;
use plan::{Moves, Song, Step, Waiting, plan, snapshot};
use tutti_units::{Frame, Samples};

const CAPACITY: usize = 32;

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

/// What a command did or will do, from [`Machine::command_step`] or [`Machine::steps`].
///
/// See [`Machine::steps`] for an example.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct CommandStep<'a> {
    /// The number [`Machine::command`] gave the command.
    pub id: CommandId,
    /// The command.
    pub command: &'a Command,
    /// The frame it took or takes effect on. For a command that a stop cancels, the frame of the
    /// stop.
    pub frame: Frame,
    /// Whether it is applied or cancelled.
    pub result: CommandResult,
    /// The transport after it, with nothing queued.
    pub transport: &'a Transport,
}

impl Step {
    fn as_command_step(&self) -> CommandStep<'_> {
        CommandStep {
            id: self.command,
            command: &self.queued_command,
            frame: self.frame,
            result: self.result,
            transport: &self.song.transport,
        }
    }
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
/// # What a command does
///
/// The song is stopped on a beat, or playing from one. A command takes it from one to the other:
///
/// | command | while stopped | while playing |
/// | --- | --- | --- |
/// | play | playing from the same beat | nothing |
/// | stop | stopped; the position moves if its [`StopMode`](crate::StopMode) says so | stopped at the start of the song, here, or where play began |
/// | seek | stopped on the new beat | playing from the new beat |
/// | loop, tempo | the same beat, under the new loop or map | playing on from the same beat |
/// | meter | only the bars change | only the bars change |
///
/// A loop, tempo or meter like the one in force changes nothing. A stop also cancels the plays
/// given before it that still wait, whatever it does to the song.
///
/// # The life of a command
///
/// A command [`command`](Self::command) accepted *waits*. While it waits it has a frame, or none
/// if nothing that waits brings it to one. Every call that changes what waits can give it
/// another frame, or take its frame away. It ends applied or cancelled:
///
/// | from | to | when |
/// | --- | --- | --- |
/// | waiting, with a frame | applied | [`advance`](Self::advance) reaches the frame |
/// | waiting, with or without a frame | cancelled by a stop, for a play | `advance` reaches the stop's frame |
/// | waiting, with or without a frame | cancelled by you | [`cancel_if`](Self::cancel_if), [`cancel_undoing_if`](Self::cancel_undoing_if) |
///
/// [`finished`](Self::finished) reports the first two. [`command_step`](Self::command_step) says
/// what a command did, or will do.
///
/// # Moving the waiting commands
///
/// When the first frame a command can take effect on is about to move on by an amount you do not
/// yet know, as when the latency of an audio graph grows, hand your readers
/// [`Transport::until`] the frame they have computed up to, make the change, and
/// [`postpone`](Self::postpone) what waits.
///
/// # Memory
///
/// Making a new snapshot allocates, so call a `Machine` from an ordinary thread and not from the
/// audio callback. Reading a snapshot does not allocate.
#[derive(Clone, Debug)]
pub struct Machine {
    /// The song after the last step that is over.
    now: Arc<Song>,
    /// The frame of that step: no waiting command takes effect before it.
    stepped: Frame,
    /// The frame of the last `advance`, which never goes back.
    open: Frame,
    /// No command is given an earlier frame than this one, which never goes back: the latest
    /// that a command was given with or postponed to.
    floor: Frame,
    /// In the order given.
    waiting: ArrayVec<Waiting, CAPACITY>,
    /// Always `plan(now, stepped, waiting)`.
    steps: Vec<Step>,
    /// `now`, with the changes that `steps` make queued in it.
    transport: Transport,
    past: Past,
    moves: Moves,
    late: u64,
    /// The number of the next command.
    next_id: CommandId,
    /// The numbers of the last tempo and loop commands accepted.
    latest_tempo: Option<CommandId>,
    latest_loop: Option<CommandId>,
    /// Those that ended in the last `advance`, which had at most `CAPACITY` waiting.
    finished: ArrayVec<FinishedCommand, CAPACITY>,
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
        let (open, play_start) = match transport.playback() {
            Playback::Stopped { beat } => (Frame::ZERO, beat),
            Playback::Playing { since, from, .. } => (since, from),
        };
        // A new machine has nothing queued, so what it starts from is a whole song, also if the
        // snapshot given was cut and had no revision.
        transport.set_next(None);
        transport.take_revision_from_change_count();
        let moves = Moves::new(transport.locate_id());
        // Only the machine's snapshot has a revision, not the songs it keeps.
        let mut song = transport.clone();
        song.set_revision(None);
        let now = Arc::new(Song {
            transport: song,
            play_start,
        });
        Self {
            past: Past::new(open, Arc::clone(&now)),
            now,
            stepped: open,
            open,
            floor: open,
            waiting: ArrayVec::new(),
            steps: Vec::new(),
            transport,
            moves,
            late: 0,
            next_id: CommandId::FIRST,
            latest_tempo: None,
            latest_loop: None,
            finished: ArrayVec::new(),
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
        self.waiting.len()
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
        self.waiting.iter().any(|waiting| waiting.id == id)
    }

    /// Returns the frame the waiting command with the number `id` takes effect on if nothing else
    /// is given, taken back or postponed.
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
    /// Ask again after [`command`](Self::command), [`postpone`](Self::postpone),
    /// [`cancel_if`](Self::cancel_if) and the other calls that change what waits: each can move
    /// the frame. That of a command timed at a beat, bar or grid line moves with the tempo, the
    /// meter, the loop and the position of the song.
    ///
    /// It is the frame of [`command_step`](Self::command_step), and does not allocate.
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
        let step = self.steps.iter().find(|step| step.command == id)?;
        match step.result {
            CommandResult::Applied { frame } => Some(frame),
            CommandResult::Cancelled => None,
        }
    }

    /// Returns what the command with the number `id` did, or what it will do if nothing else is
    /// given, taken back or postponed: its frame, whether it is applied or cancelled, and the
    /// transport after it.
    ///
    /// It answers for a waiting command that has a frame, and for one that is over while it is
    /// [kept](Self::set_history_length): one that the last [`advance`](Self::advance) ended, or
    /// one within the history.
    ///
    /// Returns `None` for any other: one that waits without a frame, one that was taken back,
    /// one older than what is kept, and a number that is none's.
    ///
    /// It does not allocate. For a command that is over it looks through what is kept.
    ///
    /// # Examples
    ///
    /// A play that a stop will cancel, before and after:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandResult, Machine, StopMode, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let play = Command::Play { at: At::Frame(Frame::new(900)) };
    /// let play = machine.command(play, Frame::ZERO)?.id;
    /// assert_eq!(machine.command_step(play).unwrap().frame, Frame::new(900));
    ///
    /// let stop = Command::Stop { at: At::Frame(Frame::new(500)), mode: StopMode::Pause };
    /// machine.command(stop, Frame::ZERO)?;
    /// let step = machine.command_step(play).unwrap();
    /// assert_eq!((step.frame, step.result), (Frame::new(500), CommandResult::Cancelled));
    ///
    /// machine.advance(Frame::new(500));
    /// assert_eq!(machine.command_step(play).unwrap().result, CommandResult::Cancelled);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn command_step(&self, id: CommandId) -> Option<CommandStep<'_>> {
        let step = if self.is_waiting(id) {
            self.steps.iter().find(|step| step.command == id)
        } else {
            self.past.step(id)
        };
        step.map(Step::as_command_step)
    }

    /// Returns every command that has a frame and that the machine knows of, in the order of their
    /// frames.
    ///
    /// Use it to ask about commands without having kept their numbers, such as the newest stop.
    /// For one command whose number you have, use [`command_step`](Self::command_step).
    ///
    /// First come the commands that are over, for as long as they are
    /// [kept](Self::set_history_length), and those the last [`advance`](Self::advance) ended.
    /// Then come those that wait, with what happens to them if nothing else is given, taken back
    /// or postponed. A cancelled command is among them. One that was taken back is not, nor one
    /// that waits without a frame, such as a command for a beat while the song is stopped.
    ///
    /// It does not allocate.
    ///
    /// # Examples
    ///
    /// Find the newest stop, from the end:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, StopMode, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
    /// let stop = Command::Stop { at: At::Frame(Frame::new(500)), mode: StopMode::Pause };
    /// let stop = machine.command(stop, Frame::ZERO)?.id;
    ///
    /// let newest = machine
    ///     .steps()
    ///     .rfind(|step| matches!(step.command, Command::Stop { .. }))
    ///     .expect("a stop waits");
    /// assert_eq!((newest.id, newest.frame), (stop, Frame::new(500)));
    /// assert_eq!(machine.steps().count(), 2);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn steps(&self) -> impl DoubleEndedIterator<Item = CommandStep<'_>> {
        let steps = self.past.steps().chain(self.steps.iter());
        steps.map(Step::as_command_step)
    }

    /// Returns the frame that a command given now with `from` gets at the earliest.
    ///
    /// That is `from`, unless the machine was [advanced](Self::advance) past it, or a command was
    /// given or [postponed](Self::postpone) to a later frame: see *Order* under
    /// [`command`](Self::command).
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
    /// assert_eq!(machine.earliest_frame(Frame::new(100)), Frame::new(100));
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::new(500))?;
    /// assert_eq!(machine.earliest_frame(Frame::new(100)), Frame::new(500));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn earliest_frame(&self, from: Frame) -> Frame {
        from.max(self.open).max(self.floor)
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
        mut predicate: impl FnMut(CommandId, &Command) -> bool,
    ) -> Cancelled<'_> {
        let from = from.max(self.open);
        let chosen = self
            .waiting
            .iter()
            .filter(|w| !self.takes_effect_before(w.id, from) && predicate(w.id, &w.command))
            .map(|w| w.id)
            .collect();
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
    /// seek, although one with [`StopMode::Stop`](crate::StopMode::Stop) moves the song to the
    /// start: without it the song would play on.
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
        if !self.takes_effect_at_once(command, from) {
            return Cancelled {
                commands: Vec::new(),
                transport: None,
            };
        }
        // What takes effect on `from` without the command does so before it, and cannot undo it.
        // It is also all the command can have been waiting for, as a beat does for a play.
        let after = Frame::new(self.earliest_frame(from).get().saturating_add(1));
        let chosen = self
            .waiting
            .iter()
            .filter(|w| {
                !self.takes_effect_before(w.id, after)
                    && command.is_undone_by(&w.command)
                    && predicate(w.id, &w.command)
            })
            .map(|w| w.id)
            .collect();
        self.remove(chosen)
    }

    /// Lets the commands that take effect on frame `computed` or later, and those without a
    /// frame, take effect no earlier than `to`.
    ///
    /// Each then does what it would have done had it been given with `to`. Commands that come to
    /// the same frame apply in the order you gave them. One that takes effect before `computed`
    /// does not move, whether [`advance`](Self::advance) has passed it or not: a reader may have
    /// played it. A command given from now on takes effect no earlier than `to` either.
    ///
    /// Returns the snapshot to hand to your readers. Hand it to them also if nothing moved: the
    /// one they have is cut off, and lacks what waits.
    ///
    /// # The two frames
    ///
    /// `computed` is the very frame you gave [`Transport::until`] for the snapshot your readers
    /// have while you make your change, not one you read later. They may render on past it
    /// meanwhile, on a snapshot that has nothing from `computed` on: what waits there was played
    /// by nobody and has to move. A `computed` before the newest frame advanced to counts as that
    /// frame. Do not advance the machine between the two calls.
    ///
    /// `to` is a frame that no reader has rendered by the time it gets the snapshot returned, and
    /// so never before `computed`. With a `to` before `computed` nothing moves.
    ///
    /// # Examples
    ///
    /// A play due on frame 600 starts on frame 2000, though readers rendered up to 1024 while
    /// they were without it:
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
    /// machine.command(Command::Play { at: At::Frame(Frame::new(600)) }, Frame::ZERO)?;
    /// let state = |transport: &Transport, frame: u64| {
    ///     let frame = Frame::new(frame);
    ///     transport.at(frame).position_at(frame).state
    /// };
    ///
    /// let computed = Frame::new(512);
    /// let cut = machine.transport().until(computed);
    /// // Your readers render the blocks from 512 to 1024 on `cut`: the song is stopped there.
    /// assert_eq!(state(&cut, 1_023), PlayState::Stopped);
    ///
    /// let whole = machine.postpone(computed, Frame::new(2_000)); // hand it to them
    /// assert_eq!(state(whole, 1_999), PlayState::Stopped);
    /// assert_eq!(state(whole, 2_000), PlayState::Playing);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn postpone(&mut self, computed: Frame, to: Frame) -> &Transport {
        let computed = computed.max(self.open);
        self.floor = self.floor.max(to);
        let steps = &self.steps;
        for waiting in &mut self.waiting {
            let stays = steps
                .iter()
                .any(|step| step.command == waiting.id && step.frame < computed);
            if !stays {
                waiting.earliest = waiting.earliest.max(to);
            }
        }
        self.replan();
        &self.transport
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
    /// frame that commands were [postponed](Self::postpone) to. That of a refused command does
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
        self.waiting
            .try_push(Waiting {
                id,
                command: Arc::new(command),
                earliest: from,
            })
            .map_err(|full| CommandError::Full(Arc::unwrap_or_clone(full.element().command)))?;
        self.next_id = id.next();
        self.floor = from;
        if is_tempo {
            self.latest_tempo = Some(id);
        }
        if is_loop {
            self.latest_loop = Some(id);
        }
        let changed = self.replan();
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
        self.steps.first().map(|step| step.frame)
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
        let due = self.steps.partition_point(|step| step.frame <= now);
        for step in self.steps.drain(..due) {
            self.late += u64::from(step.is_late);
            self.finished.push(FinishedCommand {
                id: step.command,
                result: step.result,
            });
            self.waiting.retain(|waiting| waiting.id != step.command);
            self.stepped = step.frame;
            let changes = !Arc::ptr_eq(&self.now, &step.song);
            if changes {
                self.now = Arc::clone(&step.song);
            }
            self.past.push(step, changes);
        }
        self.open = self.open.max(now);
        self.past.forget_old(self.open, self.finished.len());
        self.moves.keep(&self.waiting);
        // What is left of the plan is what was after what has been moved. A command that comes due
        // is no edit, so the revision stays.
        let mut transport = snapshot(&self.now, &self.steps);
        transport.set_revision(self.transport.revision());
        let changed = transport != self.transport;
        self.transport = transport;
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
    /// Memory for each command that ended within the length, and nothing for the length itself:
    /// a few dozen bytes, and for one that changed the song a [`Transport`] of a few hundred,
    /// which shares its tempo and meter maps with those made from it. A program that changes the tempo on every block of 512 frames makes some
    /// 6 000 changes a minute, a few megabytes. Looking a frame up takes the logarithm of the
    /// number of commands kept, and commands and [`advance`](Self::advance) do not look at the
    /// history but to add to it and to drop what is too old.
    pub fn set_history_length(&mut self, length: Samples) {
        self.past.set_length(length, self.open, self.finished.len());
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
        self.past.length()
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
        if frame < self.past.oldest_frame(self.open) {
            return None;
        }
        let song = self.past.song_on(frame);
        Some(if Arc::ptr_eq(song, &self.now) {
            self.transport.at(frame)
        } else {
            &song.transport
        })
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
        let first = frames.start.max(self.past.oldest_frame(self.open));
        let past = self.past.pieces(first..frames.end);
        let rest = first.max(self.past.changed_on())..frames.end;
        past.map(|(frames, song)| (frames, &song.transport))
            .chain(self.transport.spans(rest))
    }

    /// Plans what waits again, after it changed, and says whether the snapshot changed.
    fn replan(&mut self) -> bool {
        self.moves.keep(&self.waiting);
        self.steps = plan(&self.now, self.stepped, &self.waiting, &mut self.moves);
        let mut transport = snapshot(&self.now, &self.steps);
        // `==` does not compare revisions: a new one only where the song is another.
        let changed = transport != self.transport;
        let revision = self.transport.revision();
        transport.set_revision(revision.map(
            |revision| {
                if changed { revision.next() } else { revision }
            },
        ));
        self.transport = transport;
        changed
    }

    /// Returns whether the waiting command `id` takes effect, or is cancelled, before `frame`.
    fn takes_effect_before(&self, id: CommandId, frame: Frame) -> bool {
        self.steps
            .iter()
            .any(|step| step.command == id && step.frame < frame)
    }

    /// Takes the chosen commands out of the queue.
    fn remove(&mut self, chosen: ArrayVec<CommandId, CAPACITY>) -> Cancelled<'_> {
        let mut commands = Vec::new();
        for waiting in core::mem::take(&mut self.waiting) {
            if chosen.contains(&waiting.id) {
                commands.push(WaitingCommand {
                    id: waiting.id,
                    command: Arc::unwrap_or_clone(waiting.command),
                });
            } else {
                self.waiting.push(waiting);
            }
        }
        let changed = !commands.is_empty() && self.replan();
        Cancelled {
            commands,
            transport: changed.then_some(&self.transport),
        }
    }

    /// Returns whether `command`, given with `from`, would be accepted and take effect on the
    /// first frame it can.
    fn takes_effect_at_once(&self, command: &Command, from: Frame) -> bool {
        if self.refusal(command).is_some() {
            return false;
        }
        let from = self.earliest_frame(from);
        // The plan with it, which also has room for it when the queue is full. What it would
        // number is thrown away.
        let mut waiting: Vec<Waiting> = self.waiting.to_vec();
        waiting.push(Waiting {
            id: self.next_id,
            command: Arc::new(command.clone()),
            earliest: from,
        });
        plan(&self.now, self.stepped, &waiting, &mut self.moves.clone())
            .iter()
            .any(|step| step.command == self.next_id && step.frame <= from)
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
        let queued = self.waiting.iter().map(|w| &*w.command);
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
}
