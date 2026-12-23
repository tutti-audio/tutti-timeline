use core::ops::Range;
use tutti_units::{Beat, BeatDuration, LoopRange, Samples};

/// A stretch of the song that playback repeats: from `start` up to, and not including, `end`.
///
/// Both beats are finite and `end` is after `start`. Whether a region is long enough to loop
/// also depends on the tempo, the rate and the largest block, so
/// [`Transport::with_loop`](crate::Transport::with_loop) and
/// [`Machine::command`](crate::Machine::command) check that ([`LoopTooShort`]).
///
/// With the `serde` feature a region reads and writes as its two beats, and reading refuses a
/// pair that [`new`](Self::new) refuses.
///
/// # Examples
///
/// ```
/// use tutti_transport::LoopRegion;
/// use tutti_units::{Beat, BeatDuration};
///
/// let region = LoopRegion::new(Beat::new(4.0), Beat::new(8.0)).unwrap();
/// assert_eq!(region.length(), BeatDuration::new(4.0));
/// assert!(LoopRegion::new(Beat::new(8.0), Beat::new(4.0)).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(try_from = "(Beat, Beat)", into = "(Beat, Beat)")
)]
pub struct LoopRegion(LoopRange);

impl LoopRegion {
    /// Creates the region `start..end`, or `None` if either beat is not finite or `end` is not
    /// after `start`.
    #[must_use]
    pub fn new(start: Beat, end: Beat) -> Option<Self> {
        LoopRange::new(start, end).map(Self)
    }

    /// Returns `start..end`.
    #[must_use]
    pub fn get(self) -> Range<Beat> {
        self.start()..self.end()
    }

    /// Returns the first beat of the region, where playback goes on from after a wrap.
    #[must_use]
    pub fn start(self) -> Beat {
        self.0.start()
    }

    /// Returns the beat the region ends before.
    #[must_use]
    pub fn end(self) -> Beat {
        self.0.end()
    }

    /// Returns how long the region is.
    #[must_use]
    pub fn length(self) -> BeatDuration {
        self.0.length()
    }
}

/// Why `(start, end)` is not a [`LoopRegion`].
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

/// A loop region that spans fewer frames than the largest block at the tempo and rate in
/// force, so a block could hold two wraps. It is refused, never lengthened.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error(
    "the loop {}..{} is shorter than the largest block of {} frames",
    .region.start().get(),
    .region.end().get(),
    .max_block.get()
)]
pub struct LoopTooShort {
    /// The region refused.
    pub region: LoopRegion,
    /// The largest block, which the region has to span.
    pub max_block: Samples,
}
