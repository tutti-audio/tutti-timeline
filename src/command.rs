use crate::at::At;
use crate::loop_region::{LoopRegion, LoopTooShort};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Frame};

/// Where [`Command::Stop`] leaves the position.
///
/// With the `serde` feature a mode reads and writes as its name.
///
/// # Examples
///
/// The three modes side by side. Playing started on beat 4, and the stop comes two beats later:
///
/// ```
/// use tutti_timeline::{At, Command, Machine, StopMode, Transport};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
///
/// let beat_after = |mode| -> Result<Beat, tutti_timeline::CommandError> {
///     let mut machine = Machine::new(transport.clone());
///     let start = Frame::ZERO;
///     machine.command(Command::Seek { to: Beat::new(4.0), at: At::NextBlock }, start)?;
///     machine.command(Command::Play { at: At::NextBlock }, start)?;
///     let later = Frame::new(48_000);
///     machine.command(Command::Stop { at: At::Frame(later), mode }, start)?;
///     machine.advance(later);
///     Ok(machine.transport().position_at(later).beat)
/// };
/// assert_eq!(beat_after(StopMode::Stop)?, Beat::ZERO);
/// assert_eq!(beat_after(StopMode::Pause)?, Beat::new(6.0));
/// assert_eq!(beat_after(StopMode::ReturnToStart)?, Beat::new(4.0));
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StopMode {
    /// Goes back to beat 0, as the stop button of a media player does.
    Stop,
    /// Stays where it is, as a pause button does.
    Pause,
    /// Goes back to the beat that playing last started from.
    ///
    /// A [`Command::Play`] while already playing does not move that beat.
    ReturnToStart,
}

/// A change to the transport, and when it takes effect.
///
/// Give one to [`Machine::command`](crate::Machine::command). A command that changes nothing when
/// its time comes, such as a play while playing, produces no new snapshot.
///
/// # Examples
///
/// Pause on the next beat:
///
/// ```
/// use tutti_timeline::{At, Command, StopMode};
/// use tutti_units::BeatDuration;
///
/// let pause = Command::Stop { at: At::NextGrid(BeatDuration::new(1.0)), mode: StopMode::Pause };
/// assert_eq!(pause.at(), At::NextGrid(BeatDuration::new(1.0)));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Starts playing from the current position, if stopped.
    Play {
        /// When to start. Not [`At::Beat`]: a stopped transport never reaches a beat.
        at: At,
    },
    /// Stops, and leaves the position where `mode` says.
    ///
    /// On a stopped transport it only moves the position. It also cancels the plays given before it
    /// that are still waiting, even if already stopped. Plays given after it are not cancelled, and
    /// no other command cancels anything.
    Stop {
        /// When to stop.
        at: At,
        /// Where the position goes.
        mode: StopMode,
    },
    /// Moves the position to `to`, and plays on from there if playing.
    ///
    /// It counts as a [jump](crate::Jumps) even when `to` is where the position already is.
    Seek {
        /// The new position, in beats from the start of the song.
        to: Beat,
        /// When to move.
        at: At,
    },
    /// Sets the loop, or clears it.
    ///
    /// The position does not move. Playback already at or past the end of the new loop plays on.
    ///
    /// [`LoopRegion::new`] returns an `Option`, as `region` does. Unwrap it first: a pair of beats
    /// that makes no loop would otherwise clear the loop.
    ///
    /// # Examples
    ///
    /// Loop the first two bars of 4/4:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, LoopRegion};
    /// use tutti_units::Beat;
    ///
    /// let region = LoopRegion::new(Beat::new(0.0), Beat::new(8.0)).unwrap();
    /// let command = Command::Loop { region: Some(region), at: At::NextBlock };
    /// assert_eq!(command.at(), At::NextBlock);
    /// ```
    Loop {
        /// The loop, or `None` for no loop.
        region: Option<LoopRegion>,
        /// When it applies.
        at: At,
    },
    /// Replaces the tempo map, which says how fast the song goes at each beat.
    ///
    /// The position does not jump: the beat on the frame of the change stays, and the new map
    /// carries on from there.
    Tempo {
        /// The new tempo map.
        map: TempoMap,
        /// When it applies.
        at: At,
    },
    /// Replaces the meter map, which says how many beats each bar has.
    ///
    /// The position does not move and nothing jumps. Only the counting of bars and grid lines
    /// changes.
    ///
    /// # Bars
    ///
    /// The new map numbers all bars from beat 0, those before the position too. Nothing is carried
    /// over from the old map.
    ///
    /// A map made with [`MeterMap::with_change_at`] keeps the changes before a beat, so earlier
    /// bars keep their numbers. The change starts a bar, and a bar it cuts short still counts as
    /// one.
    ///
    /// The new snapshot reads every frame by the new map, even a frame before the change.
    ///
    /// # Commands already waiting
    ///
    /// A command at [`At::NextBar`] or [`At::NextGrid`] moves to the lines of the new map. It takes
    /// effect on the first of them at or after the frame of this change, which can be earlier or
    /// later than before. A line the new map puts before that frame is skipped, and the command is
    /// not late for it. A grid keeps the length in beats that its command named.
    ///
    /// Everything due on one frame is found before any of it applies. So a command due on that
    /// frame by a line of the old map still applies there.
    ///
    /// Those commands then apply in the order given. Of several meter maps the last one stays, and
    /// a tempo map and a meter map do not affect each other. A meter change timed by a bar or grid
    /// line is itself due on a line of the map it replaces.
    Meter {
        /// The new meter map.
        map: MeterMap,
        /// When it applies.
        at: At,
    },
}

impl Command {
    /// Returns when the command takes effect.
    #[must_use]
    pub fn at(&self) -> At {
        match *self {
            Self::Play { at }
            | Self::Stop { at, .. }
            | Self::Seek { at, .. }
            | Self::Loop { at, .. }
            | Self::Tempo { at, .. }
            | Self::Meter { at, .. } => at,
        }
    }

    /// Returns `true` if `later`, taking effect after this command, would undo it.
    ///
    /// A stop undoes a play, a play or a seek undoes a stop, and a seek, a loop, a tempo map or
    /// a meter map undoes an earlier one of its kind. When and how each takes effect is not
    /// compared.
    ///
    /// A program that takes commands from two places asks this before it queues one, so that
    /// what the other place has waiting does not take it back right after. See
    /// [`Machine::applies_at`](crate::Machine::applies_at).
    ///
    /// # Examples
    ///
    /// A stop that waits would undo a play given before it takes effect:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, StopMode};
    ///
    /// let play = Command::Play { at: At::NextBlock };
    /// let stop = Command::Stop { at: At::NextBar, mode: StopMode::Stop };
    ///
    /// assert!(play.is_undone_by(&stop));
    /// assert!(!play.is_undone_by(&play));
    /// ```
    #[must_use]
    pub fn is_undone_by(&self, later: &Command) -> bool {
        matches!(
            (self, later),
            (Self::Play { .. }, Self::Stop { .. })
                | (Self::Stop { .. }, Self::Play { .. } | Self::Seek { .. })
                | (Self::Seek { .. }, Self::Seek { .. })
                | (Self::Loop { .. }, Self::Loop { .. })
                | (Self::Tempo { .. }, Self::Tempo { .. })
                | (Self::Meter { .. }, Self::Meter { .. })
        )
    }
}

/// The number of a command, given by [`Machine::command`](crate::Machine::command).
///
/// A later command of the same machine has a greater number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandId(u64);

impl CommandId {
    pub(crate) const FIRST: Self = Self(0);

    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// How a command ended, as [`Machine::finished`](crate::Machine::finished) reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandResult {
    /// It took effect, even if that changed nothing, such as a play while playing.
    Applied {
        /// The frame it took effect on.
        frame: Frame,
    },
    /// It was a play, and a later stop took effect before it did.
    Cancelled,
}

/// A command that has stopped waiting, from [`Machine::finished`](crate::Machine::finished).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FinishedCommand {
    /// The number of the command.
    pub id: CommandId,
    /// How it ended.
    pub result: CommandResult,
}

/// Why [`Machine::command`](crate::Machine::command) refused a command.
///
/// Every variant holds the refused command: [`into_command`](Self::into_command) gives it back.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CommandError {
    /// [`Machine::CAPACITY`](crate::Machine::CAPACITY) commands are already waiting.
    #[error("the queue of pending commands is full")]
    Full(Command),
    /// A beat that is NaN or infinite, or a grid that is not a finite length above zero.
    #[error("a command names a beat or a grid that is not one")]
    Invalid(Command),
    /// A play timed at a beat, which would never start: a stopped transport reaches none.
    #[error("a play cannot be timed at a beat: a stopped transport reaches none")]
    PlayAtBeat(Command),
    /// The command's loop or tempo map would leave a loop shorter than the largest block.
    #[error("{reason}")]
    LoopTooShort {
        /// The refused command.
        command: Command,
        /// The loop that would be too short.
        #[source]
        reason: LoopTooShort,
    },
}

impl CommandError {
    /// Returns the refused command.
    ///
    /// # Examples
    ///
    /// Take the command back and try it at another time:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, CommandError};
    /// use tutti_units::Beat;
    ///
    /// let error = CommandError::PlayAtBeat(Command::Play { at: At::Beat(Beat::new(4.0)) });
    /// assert_eq!(error.into_command().at(), At::Beat(Beat::new(4.0)));
    /// ```
    #[must_use]
    pub fn into_command(self) -> Command {
        match self {
            Self::Full(command)
            | Self::Invalid(command)
            | Self::PlayAtBeat(command)
            | Self::LoopTooShort { command, .. } => command,
        }
    }
}
