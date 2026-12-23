use tutti_units::{Beat, BeatDuration, Frame};

/// When a command takes effect.
///
/// Every command says when; "as soon as possible" is [`NextBlock`](Self::NextBlock), a choice
/// the caller writes and not a default.
///
/// A time already past when the command is applied is not dropped: the command takes effect at
/// the first frame not yet rendered and is counted as late
/// ([`Machine::late_commands`](crate::Machine::late_commands)).
///
/// With the `serde` feature an `At` reads and writes as its variant. Reading refuses a beat or
/// a grid that is NaN or infinite, and a grid that is not longer than zero.
///
/// # Examples
///
/// ```
/// use tutti_transport::At;
/// use tutti_units::{Beat, Frame};
///
/// assert_eq!(At::from(Frame::new(48_000)), At::Frame(Frame::new(48_000)));
/// assert_eq!(At::from(Beat::new(2.5)), At::Beat(Beat::new(2.5)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "AtRepr", into = "AtRepr"))]
pub enum At {
    /// A position on the engine's frame clock.
    Frame(Frame),
    /// A song position, resolved against the transport: it has a frame only while the
    /// transport plays, and a change of tempo or loop before it moves that frame.
    Beat(Beat),
    /// The next multiple of this length: a quantized start, such as "the next bar". See
    /// [`Transport::next_grid_frame`](crate::Transport::next_grid_frame) for where the
    /// multiples are counted from.
    NextGrid(BeatDuration),
    /// The first frame of the next block the engine renders.
    NextBlock,
}

impl At {
    /// Whether the time it names is one: a finite beat, or a finite grid longer than zero.
    pub(crate) fn is_valid(self) -> bool {
        match self {
            Self::Frame(_) | Self::NextBlock => true,
            Self::Beat(beat) => beat.get().is_finite(),
            Self::NextGrid(grid) => is_grid(grid),
        }
    }
}

/// Whether `grid` is a length a grid can have.
pub(crate) fn is_grid(grid: BeatDuration) -> bool {
    grid.get().is_finite() && grid.get() > 0.0
}

impl From<Frame> for At {
    /// [`At::Frame`].
    fn from(frame: Frame) -> Self {
        Self::Frame(frame)
    }
}

impl From<Beat> for At {
    /// [`At::Beat`].
    fn from(beat: Beat) -> Self {
        Self::Beat(beat)
    }
}

/// [`At`] as it is written, before its figures are checked.
#[cfg(feature = "serde")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename = "At")]
enum AtRepr {
    Frame(Frame),
    Beat(Beat),
    NextGrid(BeatDuration),
    NextBlock,
}

#[cfg(feature = "serde")]
impl From<At> for AtRepr {
    fn from(at: At) -> Self {
        match at {
            At::Frame(frame) => Self::Frame(frame),
            At::Beat(beat) => Self::Beat(beat),
            At::NextGrid(grid) => Self::NextGrid(grid),
            At::NextBlock => Self::NextBlock,
        }
    }
}

#[cfg(feature = "serde")]
impl TryFrom<AtRepr> for At {
    type Error = InvalidAt;

    fn try_from(repr: AtRepr) -> Result<Self, InvalidAt> {
        let at = match repr {
            AtRepr::Frame(frame) => Self::Frame(frame),
            AtRepr::Beat(beat) => Self::Beat(beat),
            AtRepr::NextGrid(grid) => Self::NextGrid(grid),
            AtRepr::NextBlock => Self::NextBlock,
        };
        if at.is_valid() {
            Ok(at)
        } else {
            Err(InvalidAt)
        }
    }
}

#[cfg(feature = "serde")]
#[derive(Debug, thiserror::Error)]
#[error("a command's beat must be finite, and its grid finite and longer than zero")]
struct InvalidAt;
