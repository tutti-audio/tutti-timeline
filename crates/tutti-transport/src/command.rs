use crate::at::At;
use crate::loop_region::{LoopRegion, LoopTooShort};
use tutti_tempo::TempoMap;
use tutti_units::Beat;

/// Where a [`Command::Stop`] leaves the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
/// stopped, the loop or tempo map already in force) publishes nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Starts playing from the position, if stopped.
    Play {
        /// When to start. Not [`At::Beat`]: a stopped transport reaches no beat.
        at: At,
    },
    /// Stops, and leaves the position where `mode` says. On a stopped transport it only moves
    /// the position.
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
            | Self::Tempo { at, .. } => at,
        }
    }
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
