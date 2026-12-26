use tutti_units::{Beat, BeatDuration, Frame};

/// When a command takes effect.
///
/// Every command says when; "as soon as possible" is [`NextBlock`](Self::NextBlock), a choice
/// the caller writes and not a default.
///
/// A time already past when the command is given is not dropped: the command takes effect on the
/// first frame it can, the one it is given for, and is counted as late
/// ([`Machine::late_commands`](crate::Machine::late_commands)).
///
/// With the `serde` feature an `At` reads and writes as its variant. Reading refuses a beat or
/// a grid that is NaN or infinite, and a grid that is not longer than zero.
///
/// # Examples
///
/// ```
/// use tutti_timeline::At;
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
    /// The next multiple of this length: a quantized start, such as "the next sixteenth". See
    /// [`Transport::next_grid_frame`](crate::Transport::next_grid_frame) for where the
    /// multiples are counted from. The length is in beats and a change of signature does not
    /// change it: for bars, name [`NextBar`](Self::NextBar).
    NextGrid(BeatDuration),
    /// The next bar line of the meter in force: "start on the next bar". The lines are those of
    /// [`MeterMap::next_bar_line`](tutti_music::MeterMap::next_bar_line), each as long after the
    /// one before as its signature's bar, and each change of signature one of them. They move
    /// with a change of meter, and their frames with one of tempo or loop.
    ///
    /// On the frame a line is read on, it is that frame, as a line of
    /// [`NextGrid`](Self::NextGrid) is; a frame later it is the next line.
    ///
    /// Before beat 0 the first signature's bars go on backwards. While the transport is stopped
    /// the bars are counted on the engine's clock, as `NextGrid`'s grid is: the song laid from
    /// frame 0 by the tempo map, without the loop, wherever the position stays.
    ///
    /// Under a loop the lines are those playback reaches: the region's start counts and its end
    /// does not. A loop shorter than a bar with a line inside it reaches that line once a lap. A
    /// loop with no bar line inside it has none once the lines before it have passed: the
    /// command waits, without a [deadline](crate::Machine::deadline), until a change of loop
    /// or meter gives it one.
    ///
    /// See [`Transport::next_bar_frame`](crate::Transport::next_bar_frame).
    NextBar,
    /// The frame the command is given for, `from` of
    /// [`Machine::command`](crate::Machine::command): the first that no reader has rendered.
    NextBlock,
}

impl At {
    /// Whether the time it names is one: a finite beat, or a finite grid longer than zero.
    pub(crate) fn is_valid(self) -> bool {
        match self {
            Self::Frame(_) | Self::NextBar | Self::NextBlock => true,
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
    NextBar,
    NextBlock,
}

#[cfg(feature = "serde")]
impl From<At> for AtRepr {
    fn from(at: At) -> Self {
        match at {
            At::Frame(frame) => Self::Frame(frame),
            At::Beat(beat) => Self::Beat(beat),
            At::NextGrid(grid) => Self::NextGrid(grid),
            At::NextBar => Self::NextBar,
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
            AtRepr::NextBar => Self::NextBar,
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
