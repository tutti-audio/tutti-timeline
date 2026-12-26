use core::ops::Range;
use tutti_units::{Beat, BeatDuration, LoopRange, Samples};

/// A stretch of the song that playback repeats, from a start beat up to an end beat.
///
/// The start is part of the loop and the end is not. Both are finite, and the end is after the
/// start. Set a loop with [`Command::Loop`](crate::Command::Loop).
///
/// # Examples
///
/// Two bars of 4/4, starting at the second bar:
///
/// ```
/// use tutti_timeline::LoopRegion;
/// use tutti_units::{Beat, BeatDuration};
///
/// let region = LoopRegion::new(Beat::new(4.0), Beat::new(12.0)).unwrap();
/// assert_eq!(region.start(), Beat::new(4.0));
/// assert_eq!(region.end(), Beat::new(12.0));
/// assert_eq!(region.get(), Beat::new(4.0)..Beat::new(12.0));
/// assert_eq!(region.length(), BeatDuration::new(8.0));
/// assert!(LoopRegion::new(Beat::new(8.0), Beat::new(4.0)).is_none());
/// ```
///
/// # How short a loop can be
///
/// A loop must last at least as long as the largest block of audio rendered at once. That depends
/// on the tempo and the sample rate, so it is checked where the loop is set, by
/// [`Transport::with_loop`](crate::Transport::with_loop) and
/// [`Machine::command`](crate::Machine::command). A shorter one is [`LoopTooShort`].
///
/// # Saving
///
/// With the `serde` feature a region reads and writes as its two beats. Reading refuses a pair
/// that [`new`](Self::new) refuses.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(try_from = "(Beat, Beat)", into = "(Beat, Beat)")
)]
pub struct LoopRegion(LoopRange);

impl LoopRegion {
    /// Creates the loop from `start` up to `end`.
    ///
    /// Returns `None` if either beat is not finite, or `end` is not after `start`.
    ///
    /// See [`LoopRegion`](Self#examples) for an example.
    #[must_use]
    pub fn new(start: Beat, end: Beat) -> Option<Self> {
        LoopRange::new(start, end).map(Self)
    }

    /// Returns `start..end`.
    ///
    /// See [`LoopRegion`](Self#examples) for an example.
    #[must_use]
    pub fn get(self) -> Range<Beat> {
        self.start()..self.end()
    }

    /// Returns the first beat of the loop, where playback goes back to.
    ///
    /// See [`LoopRegion`](Self#examples) for an example.
    #[must_use]
    pub fn start(self) -> Beat {
        self.0.start()
    }

    /// Returns the beat where the loop ends, which is not part of it.
    ///
    /// See [`LoopRegion`](Self#examples) for an example.
    #[must_use]
    pub fn end(self) -> Beat {
        self.0.end()
    }

    /// Returns how long the loop is, in beats.
    ///
    /// See [`LoopRegion`](Self#examples) for an example.
    #[must_use]
    pub fn length(self) -> BeatDuration {
        self.0.length()
    }
}

/// Two beats that do not make a [`LoopRegion`]: `(start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error("not a loop of finite beats with its end after its start: {0:?}")]
pub struct InvalidLoop(pub (Beat, Beat));

impl TryFrom<(Beat, Beat)> for LoopRegion {
    type Error = InvalidLoop;

    fn try_from((start, end): (Beat, Beat)) -> Result<Self, InvalidLoop> {
        Self::new(start, end).ok_or(InvalidLoop((start, end)))
    }
}

impl From<LoopRegion> for (Beat, Beat) {
    fn from(region: LoopRegion) -> Self {
        (region.start(), region.end())
    }
}

/// A loop that lasts less than the largest block, at the current tempo and sample rate.
///
/// One block could then go round it twice. The loop is refused, never made longer.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error(
    "the loop {}..{} is shorter than the largest block of {} frames",
    .region.start().get(),
    .region.end().get(),
    .max_block.get()
)]
pub struct LoopTooShort {
    /// The loop that was refused.
    pub region: LoopRegion,
    /// The largest block, which the loop has to be at least as long as.
    pub max_block: Samples,
}
