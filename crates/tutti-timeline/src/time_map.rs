//! A piecewise-linear map from a place on a timeline to a time in a source.

use alloc::vec::Vec;
use core::fmt::Debug;
use tutti_units::{Beat, BeatDuration, Quantity, Seconds, Unit};

/// How many seconds of source pass in a second: the slope of a [`TimeMap<Seconds>`]. 1 plays
/// the source at its own speed, 2 at twice it.
///
/// Finite and greater than zero (at least `f64::MIN_POSITIVE`): a map never runs backwards
/// and never stands still. What range a player can follow is the player's to check.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit)]
#[unit(Serde(feature = "serde"))]
#[unit(range(min = f64::MIN_POSITIVE, max = f64::MAX, neutral = 1.0))]
pub struct SecondsPerSecond(f64);

/// How many seconds of source pass in a beat: the slope of a [`TimeMap<Beat>`]. `60 / BPM`
/// plays the source at its own speed at that tempo: 0.5 at 120 BPM.
///
/// Finite and greater than zero (at least `f64::MIN_POSITIVE`): a map never runs backwards
/// and never stands still. What range a player can follow is the player's to check.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit)]
#[unit(Serde(feature = "serde"))]
#[unit(range(min = f64::MIN_POSITIVE, max = f64::MAX, neutral = 0.5))]
pub struct SecondsPerBeat(f64);

mod private {
    pub trait Sealed {}
    impl Sealed for tutti_units::Beat {}
    impl Sealed for tutti_units::Seconds {}
}

/// What the x-axis of a [`TimeMap`] counts: [`Beat`], for a map that follows the tempo, or
/// [`Seconds`], for one that does not. It cannot be implemented outside this crate.
pub trait TimeAxis: private::Sealed + Copy + Debug + PartialEq {
    /// A place on the axis, counted from the map's origin.
    type Offset: Unit;
    /// How fast the source passes along the axis.
    type Slope: Quantity + TryFrom<f64> + Debug + PartialEq;
}

impl TimeAxis for Beat {
    type Offset = BeatDuration;
    type Slope = SecondsPerBeat;
}

impl TimeAxis for Seconds {
    type Offset = Seconds;
    type Slope = SecondsPerSecond;
}

/// One straight piece of a [`TimeMap`]: from `start` on, the source is at `source` and passes
/// at `slope`, up to the next segment's start.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(bound(
        serialize = "A::Offset: serde::Serialize, A::Slope: serde::Serialize",
        deserialize = "A::Offset: serde::Deserialize<'de>, A::Slope: serde::Deserialize<'de>",
    ))
)]
pub struct Segment<A: TimeAxis> {
    /// Where on the axis the segment begins.
    pub start: A::Offset,
    /// The source time at `start`.
    pub source: Seconds,
    /// How fast the source passes from `start` on.
    pub slope: A::Slope,
}

impl<A: TimeAxis> Segment<A> {
    /// Returns the source time the segment's line has at `x`, which may lie outside the
    /// segment.
    #[must_use]
    pub fn source_at(&self, x: A::Offset) -> Seconds {
        Seconds::new(self.source.get() + self.slope.get() * (x.get() - self.start.get()))
    }
}

/// Why segments or markers are not a [`TimeMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimeMapError {
    /// There is no segment.
    #[error("a time map needs a segment")]
    Empty,
    /// There are more than [`TimeMap::CAPACITY`] segments.
    #[error("a time map holds no more than 4096 segments")]
    TooManySegments,
    /// A start or a source time is NaN or infinite, or the segment before reaches no finite
    /// source time at this one's start.
    #[error("segment {index} of a time map is not finite")]
    NotFinite {
        /// The segment or marker, counted from 0.
        index: usize,
    },
    /// A start is not after the one before it.
    #[error("segment {index} of a time map does not start after the one before")]
    OutOfOrder {
        /// The segment or marker, counted from 0.
        index: usize,
    },
    /// No slope leads from the marker before to this one: its source time is not later, or
    /// too far later for an `f64`.
    #[error("marker {index} of a time map has no later source time than the one before")]
    NotRising {
        /// The marker, counted from 0.
        index: usize,
    },
}

/// A piecewise-linear map from a place on a timeline, counted from an origin such as a clip's
/// start, to a time in a source such as a sample.
///
/// The axis `A` says what the place is counted in. A [`TimeMap<Beat>`] follows the tempo: its
/// segments start at beats and its slopes are [`SecondsPerBeat`]. A [`TimeMap<Seconds>`] does
/// not: its segments start at seconds and its slopes are [`SecondsPerSecond`]. The source time
/// is in seconds, so a map does not depend on a sample rate, and it may be negative.
///
/// Each segment runs to the next one's start and the last has no end; before the first
/// start the first segment's line goes back. A constant rate is one segment, and a warp
/// marker is a segment boundary.
///
/// Where a segment's source time differs from where the one before ended by more than
/// [`TOLERANCE`](Self::TOLERANCE), the source [jumps](Self::jumps_at) there.
///
/// Making a map allocates; reading one does not.
///
/// With the `serde` feature a map reads and writes as its segments, and reading refuses what
/// [`new`](Self::new) refuses.
///
/// # Examples
///
/// ```
/// use tutti_timeline::{Segment, SecondsPerBeat, TimeMap};
/// use tutti_units::{Beat, BeatDuration, Seconds};
///
/// // The first beat of the clip holds 0.5 s of source, and each later beat 0.6 s.
/// let map: TimeMap<Beat> = TimeMap::from_markers(
///     [
///         (BeatDuration::new(0.0), Seconds::new(0.0)),
///         (BeatDuration::new(1.0), Seconds::new(0.5)),
///     ],
///     SecondsPerBeat::new(0.6).unwrap(),
/// )?;
/// assert_eq!(map.source_at(BeatDuration::new(0.5)), Seconds::new(0.25));
/// assert_eq!(map.source_at(BeatDuration::new(2.0)), Seconds::new(1.1));
/// # Ok::<(), tutti_timeline::TimeMapError>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap<A: TimeAxis> {
    segments: Vec<Segment<A>>,
}

impl<A: TimeAxis> TimeMap<A> {
    /// The most segments of a map.
    pub const CAPACITY: usize = 4096;

    /// How far apart, in source time, the end of a segment and the start of the next may be
    /// and still be one place: a nanosecond, which is above the rounding of a computed slope
    /// over any sample and below a thousandth of a frame at any rate up to 1 MHz.
    pub const TOLERANCE: Seconds = Seconds::new(1e-9);

    /// Creates the map of `segments`, given in order.
    ///
    /// # Errors
    ///
    /// [`TimeMapError`]: no segment, more than [`CAPACITY`](Self::CAPACITY), a figure that is
    /// not finite, or a start that is not after the one before.
    pub fn new(segments: impl IntoIterator<Item = Segment<A>>) -> Result<Self, TimeMapError> {
        let segments: Vec<Segment<A>> = segments.into_iter().take(Self::CAPACITY + 1).collect();
        if segments.is_empty() {
            return Err(TimeMapError::Empty);
        }
        if segments.len() > Self::CAPACITY {
            return Err(TimeMapError::TooManySegments);
        }
        for (index, segment) in segments.iter().enumerate() {
            let finite = segment.start.get().is_finite() && segment.source.get().is_finite();
            if !finite {
                return Err(TimeMapError::NotFinite { index });
            }
            if let Some(before) = index.checked_sub(1).map(|i| &segments[i]) {
                if segment.start.get() <= before.start.get() {
                    return Err(TimeMapError::OutOfOrder { index });
                }
                if !before.source_at(segment.start).get().is_finite() {
                    return Err(TimeMapError::NotFinite { index });
                }
            }
        }
        Ok(Self { segments })
    }

    /// Creates the map through `markers`, each a place on the axis and the source time there,
    /// given in order: the slope between two markers is the one that joins them, and from
    /// the last marker on it is `after`.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), and [`TimeMapError::NotRising`] where a marker's source time is
    /// not later than the one before.
    pub fn from_markers(
        markers: impl IntoIterator<Item = (A::Offset, Seconds)>,
        after: A::Slope,
    ) -> Result<Self, TimeMapError> {
        let mut markers = markers.into_iter().peekable();
        let mut segments = Vec::new();
        let mut index = 0;
        while let Some((start, source)) = markers.next() {
            if !(start.get().is_finite() && source.get().is_finite()) {
                return Err(TimeMapError::NotFinite { index });
            }
            let slope = match markers.peek() {
                None => after,
                Some(&(end, there)) => {
                    let next = index + 1;
                    if !(end.get().is_finite() && there.get().is_finite()) {
                        return Err(TimeMapError::NotFinite { index: next });
                    }
                    if end.get() <= start.get() {
                        return Err(TimeMapError::OutOfOrder { index: next });
                    }
                    let slope = (there.get() - source.get()) / (end.get() - start.get());
                    A::Slope::try_from(slope)
                        .map_err(|_| TimeMapError::NotRising { index: next })?
                }
            };
            segments.push(Segment {
                start,
                source,
                slope,
            });
            index += 1;
            if segments.len() > Self::CAPACITY {
                return Err(TimeMapError::TooManySegments);
            }
        }
        Self::new(segments)
    }

    /// Returns the segments, in order; there is at least one.
    #[must_use]
    pub fn segments(&self) -> &[Segment<A>] {
        &self.segments
    }

    /// Returns the index of the segment in force at `x`: the last that starts at or before it,
    /// or the first for an `x` before every start (or NaN).
    ///
    /// `hint` is where the last answer was: it and the segment after it are tried before a
    /// binary search, so reading along the map takes no search. Any value is a valid hint,
    /// and it is set to the answer.
    #[must_use]
    pub fn segment_at(&self, x: A::Offset, hint: &mut usize) -> usize {
        let x = x.get();
        let segments = &self.segments;
        let holds = |i: usize| {
            segments[i].start.get() <= x
                && segments.get(i + 1).is_none_or(|next| x < next.start.get())
        };
        let near = (*hint).min(segments.len() - 1);
        let index = if holds(near) {
            near
        } else if near + 1 < segments.len() && holds(near + 1) {
            near + 1
        } else {
            segments
                .partition_point(|s| s.start.get() <= x)
                .saturating_sub(1)
        };
        *hint = index;
        index
    }

    /// Returns the source time at `x`.
    #[must_use]
    pub fn source_at(&self, x: A::Offset) -> Seconds {
        self.segments[self.segment_at(x, &mut 0)].source_at(x)
    }

    /// Returns whether the source jumps at the start of segment `index`: the segment before
    /// ends more than [`TOLERANCE`](Self::TOLERANCE) from where this one begins. `false` for
    /// the first segment and for an index past the last.
    #[must_use]
    pub fn jumps_at(&self, index: usize) -> bool {
        let Some([before, after]) = index
            .checked_sub(1)
            .and_then(|from| self.segments.get(from..=index))
        else {
            return false;
        };
        let apart = after.source.get() - before.source_at(after.start).get();
        apart.abs() > Self::TOLERANCE.get()
    }
}

#[cfg(feature = "serde")]
#[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
impl<A: TimeAxis> serde::Serialize for TimeMap<A>
where
    A::Offset: serde::Serialize,
    A::Slope: serde::Serialize,
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.segments.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
#[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
impl<'de, A: TimeAxis> serde::Deserialize<'de> for TimeMap<A>
where
    A::Offset: serde::Deserialize<'de>,
    A::Slope: serde::Deserialize<'de>,
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let segments = Vec::<Segment<A>>::deserialize(deserializer)?;
        Self::new(segments).map_err(serde::de::Error::custom)
    }
}
