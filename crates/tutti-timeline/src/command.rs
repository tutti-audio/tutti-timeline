use crate::at::At;
use crate::loop_region::{LoopRegion, LoopTooShort};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Frame};

/// Where a [`Command::Stop`] leaves the position.
///
/// With the `serde` feature a mode reads and writes as its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum StopMode {
    /// On beat 0.
    Stop,
    /// Where it is.
    Pause,
    /// On the beat the last [`Command::Play`] started from.
    ReturnToStart,
}

/// A change to the transport and when it takes effect.
///
/// A command that changes nothing when it takes effect (a play while playing, a pause while
/// stopped, the loop, tempo map or meter map already in force) publishes nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Starts playing from the position, if stopped.
    Play {
        /// When to start. Not [`At::Beat`]: a stopped transport reaches no beat.
        at: At,
    },
    /// Stops, and leaves the position where `mode` says. On a stopped transport it only moves
    /// the position. It cancels the plays given before it that are still pending.
    Stop {
        /// When to stop.
        at: At,
        /// Where the position goes.
        mode: StopMode,
    },
    /// Moves the position to `to`, playing on from there if playing. It is a jump whether or
    /// not the position changes.
    Seek {
        /// The new position.
        to: Beat,
        /// When to move.
        at: At,
    },
    /// Sets or clears the loop. The position does not move: playback at or past the new
    /// region's end plays on.
    Loop {
        /// The loop, or none.
        region: Option<LoopRegion>,
        /// When it applies.
        at: At,
    },
    /// Replaces the tempo map. The position is continuous: the beat on the frame it takes
    /// effect stays, and the new map carries it on from there.
    Tempo {
        /// The new map.
        map: TempoMap,
        /// When it applies.
        at: At,
    },
    /// Replaces the meter map. The position does not move and nothing jumps: what changes is
    /// how the song is counted, its bars and the lines of its grids.
    ///
    /// # Bars
    ///
    /// Bars are numbered by the new map from beat 0, those before the position too; nothing is
    /// carried over from the old one. A map made with
    /// [`MeterMap::with_change_at`] keeps the changes before a beat, so the bars before it keep
    /// their numbers, and the change starts a bar: one it cuts short is counted as a bar. The
    /// snapshot with the new map reads every frame by it, one before the change took effect
    /// too.
    ///
    /// # Queued commands
    ///
    /// A command timed by [`At::NextBar`] or [`At::NextGrid`] takes the lines of the new map
    /// from the frame this takes effect on: it is due on the first of them at or after that
    /// frame, earlier or later than it was. A line the new map puts before that frame is passed
    /// over, and the command is not late for it. A grid keeps the length in beats its command
    /// names; the bars of the new map are [`At::NextBar`]'s.
    ///
    /// What is due on one frame is found before any of it applies, so a command due there by a
    /// line of the old map still applies there. The commands then apply in the order given: of
    /// several meter maps the last stands, and a tempo map and a meter map do not affect each
    /// other. A meter change timed by [`At::NextBar`] or
    /// [`At::NextGrid`] is itself due on a line of the map it replaces.
    Meter {
        /// The new map.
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
}

/// The number of a command, given by [`Machine::command`](crate::Machine::command). A later command
/// of the same machine has a greater one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandId(u64);

impl CommandId {
    pub(crate) const FIRST: Self = Self(0);

    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandOutcome {
    /// It took effect, also if that changed nothing, as a play while playing.
    Applied {
        /// The frame it took effect on.
        frame: Frame,
    },
    /// It was a play, and a stop given after it took effect first.
    Cancelled,
}

/// A command that is no longer pending, from [`Machine::finished`](crate::Machine::finished).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FinishedCommand {
    /// The number of the command.
    pub id: CommandId,
    /// How it ended.
    pub outcome: CommandOutcome,
}

/// Why [`Machine::command`](crate::Machine::command) refused a command. Each variant gives the
/// command back.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CommandError {
    /// As many commands as [`Machine::CAPACITY`](crate::Machine::CAPACITY) are pending.
    #[error("the queue of pending commands is full")]
    Full(Command),
    /// A beat that is NaN or infinite, or a grid that is not finite and longer than zero.
    #[error("a command names a beat or a grid that is not one")]
    Invalid(Command),
    /// A play timed at a beat: a stopped transport reaches none, so it would never start.
    #[error("a play cannot be timed at a beat: a stopped transport reaches none")]
    PlayAtBeat(Command),
    /// The command's loop, or its tempo map, would leave a loop shorter than the largest block.
    #[error("{reason}")]
    LoopTooShort {
        /// The command refused.
        command: Command,
        /// The loop that would be too short.
        #[source]
        reason: LoopTooShort,
    },
}

impl CommandError {
    /// Returns the refused command.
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
