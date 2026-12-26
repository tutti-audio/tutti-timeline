//! Where a player is in its source, from a place on the timeline.

use alloc::vec::Vec;
use core::fmt::Debug;
use tutti_units::{Beat, BeatDuration, Quantity, Seconds, Unit};

/// How many seconds of source play in one second: 1 is normal speed, 2 is twice as fast.
///
/// This is the slope of a [`TimeMap<Seconds>`].
///
/// It is finite and above zero (at least `f64::MIN_POSITIVE`), so a map never runs backwards or
/// stands still. Which speeds a player can follow is for the player to check.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Unit)]
#[unit(Serde(feature = "serde"))]
#[unit(range(min = f64::MIN_POSITIVE, max = f64::MAX, neutral = 1.0))]
pub struct SecondsPerSecond(f64);

/// How many seconds of source play in one beat.
///
/// This is the slope of a [`TimeMap<Beat>`]. `60 / BPM` plays the source at its own speed at that
/// tempo.
///
/// It is finite and above zero (at least `f64::MIN_POSITIVE`), so a map never runs backwards or
/// stands still. Which speeds a player can follow is for the player to check.
///
/// # Examples
///
/// A recording made at 120 BPM has half a second to a beat:
///
/// ```
/// use tutti_timeline::SecondsPerBeat;
///
/// assert_eq!(SecondsPerBeat::new(60.0 / 120.0).unwrap().get(), 0.5);
/// assert!(SecondsPerBeat::new(0.0).is_none());
/// ```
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

/// What a [`TimeMap`] counts along: [`Beat`] to follow the tempo, or [`Seconds`] not to.
///
/// It cannot be implemented outside this crate.
pub trait TimeAxis: private::Sealed + Copy + Debug + PartialEq {
    /// A place on the axis, counted from the map's start.
    type Offset: Unit;
    /// How fast the source plays along the axis.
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

/// One straight piece of a [`TimeMap`].
///
/// From `start` on, the source is at `source` and plays at `slope`, until the next segment
/// starts.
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
    /// The time in the source at `start`.
    pub source: Seconds,
    /// How fast the source plays from `start` on.
    pub slope: A::Slope,
}

impl<A: TimeAxis> Segment<A> {
    /// Returns the source time at `x` on this segment's line.
    ///
    /// `x` may lie outside the segment.
    ///
    /// # Examples
    ///
    /// At twice the speed, one second on the timeline is two seconds of source:
    ///
    /// ```
    /// use tutti_timeline::{Segment, SecondsPerSecond};
    /// use tutti_units::Seconds;
    ///
    /// let segment = Segment::<Seconds> {
    ///     start: Seconds::new(1.0),
    ///     source: Seconds::new(10.0),
    ///     slope: SecondsPerSecond::new(2.0).unwrap(),
    /// };
    /// assert_eq!(segment.source_at(Seconds::new(2.0)), Seconds::new(12.0));
    /// ```
    #[must_use]
    pub fn source_at(&self, x: A::Offset) -> Seconds {
        Seconds::new(self.source.get() + self.slope.get() * (x.get() - self.start.get()))
    }
}

/// Why a list of segments or markers is not a [`TimeMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimeMapError {
    /// There is no segment.
    #[error("a time map needs a segment")]
    Empty,
    /// There are more than [`TimeMap::CAPACITY`] segments.
    #[error("a time map holds no more than 4096 segments")]
    TooManySegments,
    /// A start or source time is NaN or infinite, or the segment before reaches no finite source
    /// time here.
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
    /// No speed leads from the marker before to this one: its source time is not later, or is too
    /// much later for an `f64`.
    #[error("marker {index} of a time map has no later source time than the one before")]
    NotRising {
        /// The marker, counted from 0.
        index: usize,
    },
}

/// Says where in a source, such as a recording, a player is at each place on the timeline.
///
/// The places are counted from a start of your choosing, such as the start of a clip. The source
/// time is in seconds, so a map does not depend on a sample rate, and may be negative.
///
/// The axis `A` decides what the places are counted in. A [`TimeMap<Beat>`] follows the tempo: its
/// segments start at beats, and its speeds are [`SecondsPerBeat`]. A [`TimeMap<Seconds>`] does
/// not: it starts segments at seconds, and its speeds are [`SecondsPerSecond`].
///
/// A constant speed is one segment. A *warp marker*, which pins a place in the recording to a
/// beat, is where two segments meet.
///
/// # Examples
///
/// One beat of the clip holds 0.5 s of source, and each later beat 0.6 s:
///
/// ```
/// use tutti_timeline::{Segment, SecondsPerBeat, TimeMap};
/// use tutti_units::{Beat, BeatDuration, Seconds};
///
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
///
/// # Ends and jumps
///
/// Each segment runs to the next one's start, and the last has no end. Before the first start,
/// the first segment's line continues backwards.
///
/// Where a segment's source time differs from where the one before ended by more than
/// [`TOLERANCE`](Self::TOLERANCE), the source [jumps](Self::jumps_at).
///
/// # Memory and saving
///
/// Making a map allocates, and reading one does not. With the `serde` feature a map reads and
/// writes as its segments, and reading refuses what [`new`](Self::new) refuses.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap<A: TimeAxis> {
    segments: Vec<Segment<A>>,
}

impl<A: TimeAxis> TimeMap<A> {
    /// The most segments in a map.
    pub const CAPACITY: usize = 4096;

    /// How far apart in source time two segments may meet and still count as one place.
    ///
    /// It is a nanosecond: more than the rounding of a computed speed, and less than a thousandth
    /// of a frame at any sample rate up to 1 MHz.
    pub const TOLERANCE: Seconds = Seconds::new(1e-9);

    /// Creates a map from `segments`, given in order.
    ///
    /// # Errors
    ///
    /// Returns [`TimeMapError`] if there is no segment or more than [`CAPACITY`](Self::CAPACITY), a
    /// number is not finite, or a start is not after the one before.
    ///
    /// # Examples
    ///
    /// An empty list, and two segments in the wrong order:
    ///
    /// ```
    /// use tutti_timeline::{Segment, SecondsPerSecond, TimeMap, TimeMapError};
    /// use tutti_units::Seconds;
    ///
    /// let slope = SecondsPerSecond::new(1.0).unwrap();
    /// let at = |s| Segment::<Seconds> { start: Seconds::new(s), source: Seconds::new(s), slope };
    ///
    /// assert!(TimeMap::new([at(0.0), at(4.0)]).is_ok());
    /// assert_eq!(TimeMap::<Seconds>::new([]), Err(TimeMapError::Empty));
    /// assert_eq!(TimeMap::new([at(4.0), at(0.0)]), Err(TimeMapError::OutOfOrder { index: 1 }));
    /// ```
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

    /// Creates a map through `markers`, given in order.
    ///
    /// A marker is a place on the axis and the source time there. Between two markers the speed is
    /// the one that joins them. From the last marker on, it is `after`.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), plus [`TimeMapError::NotRising`] if a marker's source time is not
    /// later than the one before.
    ///
    /// # Examples
    ///
    /// A source time that goes backwards has no speed leading to it:
    ///
    /// ```
    /// use tutti_timeline::{SecondsPerSecond, TimeMap, TimeMapError};
    /// use tutti_units::Seconds;
    ///
    /// let s = Seconds::new;
    /// let after = SecondsPerSecond::new(1.0).unwrap();
    /// // Ten seconds of the source in five: twice the speed.
    /// let map: TimeMap<Seconds> = TimeMap::from_markers([(s(0.0), s(0.0)), (s(5.0), s(10.0))], after)?;
    /// assert_eq!(map.segments()[0].slope.get(), 2.0);
    ///
    /// let backwards = TimeMap::<Seconds>::from_markers([(s(0.0), s(9.0)), (s(5.0), s(1.0))], after);
    /// assert_eq!(backwards, Err(TimeMapError::NotRising { index: 1 }));
    /// # Ok::<(), TimeMapError>(())
    /// ```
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

    /// Returns the segments, in order. There is at least one.
    #[must_use]
    pub fn segments(&self) -> &[Segment<A>] {
        &self.segments
    }

    /// Returns the number of the segment in force at `x`.
    ///
    /// That is the last one starting at or before `x`, or the first if `x` is before every start or
    /// is NaN.
    ///
    /// `hint` is where the last answer was. It and the next segment are tried first, so reading
    /// along the map takes no search. Any value is a valid hint, and it is set to the answer.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::{SecondsPerSecond, TimeMap};
    /// use tutti_units::Seconds;
    ///
    /// let speed = SecondsPerSecond::new(1.0).unwrap();
    /// let markers = [0.0, 10.0].map(|s| (Seconds::new(s), Seconds::new(s)));
    /// let map: TimeMap<Seconds> = TimeMap::from_markers(markers, speed)?;
    ///
    /// let mut hint = 0;
    /// assert_eq!(map.segment_at(Seconds::new(12.0), &mut hint), 1);
    /// assert_eq!(hint, 1);
    /// # Ok::<(), tutti_timeline::TimeMapError>(())
    /// ```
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
    ///
    /// # Examples
    ///
    /// Inside the map, and before its first start:
    ///
    /// ```
    /// use tutti_timeline::{SecondsPerSecond, TimeMap};
    /// use tutti_units::Seconds;
    ///
    /// let s = Seconds::new;
    /// let speed = SecondsPerSecond::new(2.0).unwrap();
    /// let map: TimeMap<Seconds> = TimeMap::from_markers([(s(1.0), s(10.0))], speed)?;
    /// assert_eq!(map.source_at(s(3.0)), s(14.0));
    /// // The first segment's line goes back.
    /// assert_eq!(map.source_at(s(0.0)), s(8.0));
    /// # Ok::<(), tutti_timeline::TimeMapError>(())
    /// ```
    #[must_use]
    pub fn source_at(&self, x: A::Offset) -> Seconds {
        self.segments[self.segment_at(x, &mut 0)].source_at(x)
    }

    /// Returns `true` if the source jumps where segment number `index` starts.
    ///
    /// That is when the segment before ends more than [`TOLERANCE`](Self::TOLERANCE) away from
    /// where this one begins. It is `false` for the first segment and for a number past the last.
    ///
    /// # Examples
    ///
    /// The second segment skips back to the start of the recording:
    ///
    /// ```
    /// use tutti_timeline::{Segment, SecondsPerSecond, TimeMap};
    /// use tutti_units::Seconds;
    ///
    /// let slope = SecondsPerSecond::new(1.0).unwrap();
    /// let from_start = |start| Segment::<Seconds> { start, source: Seconds::new(0.0), slope };
    /// let map = TimeMap::new([from_start(Seconds::new(0.0)), from_start(Seconds::new(4.0))])?;
    /// assert!(map.jumps_at(1));
    /// assert!(!map.jumps_at(0));
    /// # Ok::<(), tutti_timeline::TimeMapError>(())
    /// ```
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
