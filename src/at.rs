use tutti_units::{Beat, BeatDuration, Frame};

/// When a command takes effect.
///
/// Every command says when. For "as soon as possible", use [`NextBlock`](Self::NextBlock).
///
/// # Examples
///
/// A frame or a beat converts into an `At`:
///
/// ```
/// use tutti_timeline::At;
/// use tutti_units::{Beat, Frame};
///
/// assert_eq!(At::from(Frame::new(48_000)), At::Frame(Frame::new(48_000)));
/// assert_eq!(At::from(Beat::new(2.5)), At::Beat(Beat::new(2.5)));
/// ```
///
/// # Times that have passed
///
/// A command whose time has passed is not dropped. It takes effect on the first frame it can, and
/// [`Machine::late_commands`](crate::Machine::late_commands) counts it.
///
/// # Saving
///
/// With the `serde` feature an `At` reads and writes as its variant. Reading refuses a beat that
/// is NaN or infinite, and a grid that is not a finite length above zero.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "AtRepr", into = "AtRepr"))]
pub enum At {
    /// On a frame of the audio: 48 000 frames are a second at 48 kHz.
    Frame(Frame),
    /// At a position in the song, counted in beats.
    ///
    /// It has a frame only while the transport plays. A change of tempo or loop before it moves that
    /// frame.
    Beat(Beat),
    /// On the next multiple of a length in beats, such as the next sixteenth note.
    ///
    /// [`Transport::next_grid_frame`](crate::Transport::next_grid_frame) says where the multiples are
    /// counted from. A change of time signature does not change the length. For bars, use
    /// [`NextBar`](Self::NextBar).
    NextGrid(BeatDuration),
    /// On the next bar line: "start on the next bar".
    ///
    /// The lines are those of
    /// [`MeterMap::next_bar_line`](tutti_music::MeterMap::next_bar_line). Each comes one bar of the
    /// time signature after the one before, and each change of signature is a line too. A change of
    /// meter moves the lines. A change of tempo or loop moves their frames.
    ///
    /// On the exact frame of a line, the command takes effect there. One frame later it waits for
    /// the next line, as [`NextGrid`](Self::NextGrid) does:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{BeatDuration, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let deadline = |at, now| {
    ///     let mut machine = Machine::new(transport.clone());
    ///     machine.command(Command::Play { at }, Frame::new(now)).unwrap();
    ///     machine.deadline()
    /// };
    /// // At 120 BPM a bar of 4/4 is 96 000 frames, and a beat 24 000.
    /// assert_eq!(deadline(At::NextBar, 0), Some(Frame::new(0)));
    /// assert_eq!(deadline(At::NextBar, 1), Some(Frame::new(96_000)));
    /// assert_eq!(deadline(At::NextGrid(BeatDuration::new(1.0)), 1), Some(Frame::new(24_000)));
    /// ```
    ///
    /// Before beat 0, the bars of the first signature continue backwards.
    ///
    /// While stopped, bars are counted on the engine's clock: as if the song played from frame 0 by
    /// the tempo map, with no loop, whatever the position is.
    ///
    /// With a loop, only the lines that playback reaches count: the loop's start does, its end does
    /// not. A loop shorter than a bar with a line inside reaches that line once each time round. With
    /// no line inside, the command waits with no [deadline](crate::Machine::deadline) once earlier
    /// lines have passed. A change of loop or meter gives it one.
    ///
    /// See [`Transport::next_bar_frame`](crate::Transport::next_bar_frame).
    NextBar,
    /// On the first frame that no reader has rendered: the `from` given to
    /// [`Machine::command`](crate::Machine::command).
    ///
    /// This is "as soon as possible".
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
