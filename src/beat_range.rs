//! Following the song through a range of beats.

use crate::loop_region::LoopRegion;
use crate::transport::{LocateId, Playback, Transport};
use core::iter::FusedIterator;
use core::ops::{Bound, Range, RangeBounds};
use tutti_units::{Beat, Frame, Samples};

/// Follows the song and says on which frames it is inside a range of beats.
///
/// A range of beats is not a range of frames: the song can stop before its end, jump away, go
/// round a loop and come by again, or change tempo on the way. A tracker is told what was
/// playing, a span of frames at a time, and answers with the [`Pass`]es that begin and end in
/// that span. Recording from one beat to another, recording each lap of a loop as a take of its
/// own, and writing part of a song to a file all come to this.
///
/// # Examples
///
/// The first two laps of a loop of two beats, at 120 BPM and 48 kHz:
///
/// ```
/// use tutti_timeline::{BeatRangeTracker, LoopRegion, Pass, PassEnd, Playback, Transport};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// let bar = LoopRegion::new(Beat::ZERO, Beat::new(2.0)).unwrap();
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = transport.with_playback(playing)?.with_loop(Some(bar))?;
///
/// let mut takes = BeatRangeTracker::new(Beat::ZERO..Beat::new(2.0)).unwrap();
/// let passes: Vec<_> = takes.follow(&transport, Frame::ZERO..Frame::new(50_000)).collect();
/// assert_eq!(
///     passes,
///     [
///         Pass::Began { frame: Frame::ZERO },
///         Pass::Ended { frame: Frame::new(48_000), end: PassEnd::Reached },
///         Pass::Began { frame: Frame::new(48_000) },
///     ],
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # When does a pass begin and end?
///
/// The first pass begins on the frame playback reaches the start of the range: by playing up to
/// it, or by a seek or a loop wrap that lands on it. After that, each lap of a loop that lands
/// inside the range begins another, even past the start. A range with no start begins as soon as
/// playback runs before its end, and one with no end goes on until a jump or a stop.
///
/// A pass ends on the first of: the end of the range, a jump, or a stop. A range that ends where
/// a loop does reaches its end on each wrap, whatever is queued for that frame. A pass takes at
/// least one frame.
///
/// Frames that do not follow on from the last ones end a pass too, with [`PassEnd::Missed`].
#[derive(Clone, Debug)]
pub struct BeatRangeTracker {
    start: Option<Beat>,
    end: Option<Beat>,
    /// Inside a pass, and the first frame a jump or the end can end it on.
    ends_from: Option<Frame>,
    has_begun: bool,
    /// The start beat is reached on this frame, which the next span begins with.
    begins_on: Option<Frame>,
    /// The frame the last pass reached the end on: only a jump there begins another.
    reached_on: Option<Frame>,
    locate_id: Option<LocateId>,
    /// The loop of the newest transport followed, which wraps before a change on a frame.
    loop_region: Option<LoopRegion>,
    /// The frame after the newest one followed.
    next_frame: Option<Frame>,
}

/// The start or the end of one time through a range of beats, from
/// [`BeatRangeTracker::follow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pass {
    /// The song is inside the range from `frame` on.
    Began {
        /// The first frame inside.
        frame: Frame,
    },
    /// The song is inside the range no more.
    Ended {
        /// The first frame outside: the pass is the frames before it.
        frame: Frame,
        /// What ended it.
        end: PassEnd,
    },
}

/// Why a [`Pass`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PassEnd {
    /// Playback reached the end of the range.
    Reached,
    /// A loop took the song back.
    Looped,
    /// A seek, or anything else that was asked for, moved the song while it played.
    Moved,
    /// Playback stopped.
    Stopped,
    /// The next frames given to the tracker did not follow on: what played in between is not
    /// known.
    Missed,
}

impl BeatRangeTracker {
    /// Creates a tracker for `beats`, outside any pass.
    ///
    /// A beat is a moment, so it makes no difference whether a bound includes it. Returns `None`
    /// if a bound is not finite, or the end is not after the start.
    ///
    /// # Examples
    ///
    /// From the second bar of 4/4 to the third, and everything from beat 8 on:
    ///
    /// ```
    /// use tutti_timeline::BeatRangeTracker;
    /// use tutti_units::Beat;
    ///
    /// assert!(BeatRangeTracker::new(Beat::new(4.0)..Beat::new(8.0)).is_some());
    /// assert!(BeatRangeTracker::new(Beat::new(8.0)..).is_some());
    /// assert!(BeatRangeTracker::new(Beat::new(8.0)..Beat::new(8.0)).is_none());
    /// ```
    #[must_use]
    pub fn new(beats: impl RangeBounds<Beat>) -> Option<Self> {
        let to_beat = |bound: Bound<&Beat>| match bound {
            Bound::Included(beat) | Bound::Excluded(beat) => Some(*beat),
            Bound::Unbounded => None,
        };
        let (start, end) = (to_beat(beats.start_bound()), to_beat(beats.end_bound()));
        let is_finite = [start, end]
            .into_iter()
            .flatten()
            .all(|beat| beat.get().is_finite());
        let is_empty = start.zip(end).is_some_and(|(start, end)| start >= end);
        (is_finite && !is_empty).then_some(Self::outside(start, end))
    }

    fn outside(start: Option<Beat>, end: Option<Beat>) -> Self {
        Self {
            start,
            end,
            ends_from: None,
            has_begun: false,
            begins_on: None,
            reached_on: None,
            locate_id: None,
            loop_region: None,
            next_frame: None,
        }
    }

    /// Makes the tracker as it was when it was created, with its range.
    ///
    /// # Examples
    ///
    /// Use one tracker for one recording after another:
    ///
    /// ```
    /// use tutti_timeline::{BeatRangeTracker, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let transport = transport.with_playback(playing)?;
    /// let mut tracker = BeatRangeTracker::new(Beat::ZERO..).unwrap();
    /// tracker.follow(&transport, Frame::ZERO..Frame::new(512));
    /// assert!(tracker.is_inside());
    ///
    /// tracker.reset();
    /// assert!(!tracker.is_inside());
    /// # Ok::<(), tutti_timeline::NotFinite>(())
    /// ```
    pub fn reset(&mut self) {
        *self = Self::outside(self.start, self.end);
    }

    /// Returns the beat the range starts on, or `None` if it has no start.
    #[must_use]
    pub fn start(&self) -> Option<Beat> {
        self.start
    }

    /// Returns the beat the range ends on, or `None` if it has no end.
    #[must_use]
    pub fn end(&self) -> Option<Beat> {
        self.end
    }

    /// Follows the song over `frames` and returns the passes that begin and end in them.
    ///
    /// Give it each span once, in order, with a transport that was in force for it: the current
    /// one before the machine is advanced past the span, or the pieces of
    /// [`Machine::spans`](crate::Machine::spans) at any time later that its history reaches.
    /// Changes queued in `transport` are followed on their frames.
    ///
    /// If `frames` do not start where the last ones ended, a pass the tracker is in ends there
    /// with [`PassEnd::Missed`]. So it does when [`Machine::spans`](crate::Machine::spans) has
    /// left out what its history forgot.
    ///
    /// The span is followed as far as the iterator is read, and all of it once the iterator is
    /// dropped. A pass that ends on the frame after `frames` can be given with them.
    ///
    /// # Examples
    ///
    /// A recorder keeps the frames of each block that are in the range, at 120 BPM and
    /// 48 kHz:
    ///
    /// ```
    /// use tutti_timeline::{BeatRangeTracker, Pass, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let transport = transport.with_playback(playing)?;
    /// let mut tracker = BeatRangeTracker::new(Beat::new(1.0)..Beat::new(2.0)).unwrap();
    ///
    /// let (mut first, mut end) = (None, None);
    /// for block in 0..200 {
    ///     let frames = Frame::new(block * 512)..Frame::new((block + 1) * 512);
    ///     for pass in tracker.follow(&transport, frames) {
    ///         match pass {
    ///             Pass::Began { frame } => first = Some(frame),
    ///             Pass::Ended { frame, .. } => end = Some(frame),
    ///         }
    ///     }
    /// }
    /// assert_eq!((first, end), (Some(Frame::new(24_000)), Some(Frame::new(48_000))));
    /// # Ok::<(), tutti_timeline::NotFinite>(())
    /// ```
    pub fn follow<'a>(&'a mut self, transport: &'a Transport, frames: Range<Frame>) -> Passes<'a> {
        let mut missed = None;
        if !frames.is_empty() {
            let expected = self.next_frame.replace(frames.end);
            if let Some(expected) = expected.filter(|expected| *expected != frames.start) {
                missed = self.is_inside().then_some(expected);
            }
        }
        Passes {
            missed,
            is_reached: false,
            from: frames.start,
            tracker: self,
            next: transport,
            piece: None,
            cursor: frames.start,
            end: frames.end,
            moved: None,
            loop_before: None,
        }
    }

    /// Returns `true` from the [`Pass::Began`] of a pass to its [`Pass::Ended`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::{BeatRangeTracker, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// // A beat is 24 000 frames.
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let transport = transport.with_playback(playing)?;
    /// let mut tracker = BeatRangeTracker::new(Beat::new(1.0)..Beat::new(2.0)).unwrap();
    ///
    /// tracker.follow(&transport, Frame::ZERO..Frame::new(30_000));
    /// assert!(tracker.is_inside());
    /// tracker.follow(&transport, Frame::new(30_000)..Frame::new(60_000));
    /// assert!(!tracker.is_inside());
    /// # Ok::<(), tutti_timeline::NotFinite>(())
    /// ```
    #[must_use]
    pub fn is_inside(&self) -> bool {
        self.ends_from.is_some()
    }

    fn is_before_end(&self, beat: Beat) -> bool {
        self.end.is_none_or(|end| beat < end)
    }

    /// The first frame from `from` on which a pass begins, up to and with `end`.
    fn find_start(
        &self,
        transport: &Transport,
        from: Frame,
        end: Frame,
        moved: Option<Frame>,
    ) -> Option<Frame> {
        let Playback::Playing { since, .. } = transport.playback() else {
            return None;
        };
        // Past the end of the range, a jump can lead back into it.
        let jumps = |from| transport.jumps_between(from, end).frames().first().copied();
        let is_jump = |frame| has_jump(transport, frame);
        let after_last = |frame| self.reached_on != Some(frame) || is_jump(frame);
        // The first frame, of `first` and the jumps after it, that `is_start` takes.
        let search = |first: Frame, is_start: &dyn Fn(Frame) -> bool| {
            let mut frame = Some(first);
            while let Some(at) = frame.filter(|at| *at < end) {
                if is_start(at) {
                    return Some(at);
                }
                frame = jumps(at + Samples::new(1));
            }
            None
        };
        let Some(start) = self.start else {
            return search(since.max(from), &|at| {
                after_last(at) && self.is_before_end(transport.position_at(at).beat)
            });
        };
        let reach = |from| {
            let frame = transport.next_frame_at(start, from);
            frame.filter(|frame| *frame <= end)
        };
        let reached = if self.begins_on == Some(from) && !is_jump(from) {
            Some(from)
        } else {
            match reach(from) {
                Some(frame) if !after_last(frame) => reach(frame + Samples::new(1)),
                frame => frame,
            }
        };
        // A later lap of a loop need not pass the start to be inside the range.
        let lap = self.has_begun.then(|| {
            search(from, &|at| {
                let beat = transport.position_at(at).beat;
                is_jump(at) && moved != Some(at) && beat >= start && self.is_before_end(beat)
            })
        });
        match (reached, lap.flatten()) {
            (Some(reached), Some(lap)) => Some(reached.min(lap)),
            (reached, lap) => reached.or(lap),
        }
    }
}

fn has_jump(transport: &Transport, frame: Frame) -> bool {
    let next = frame + Samples::new(1);
    transport.jumps_between(frame, next).total() > 0
}

/// The passes of one span of frames, from [`BeatRangeTracker::follow`].
#[derive(Debug)]
#[must_use = "iterators are lazy, though dropping this one follows the whole span"]
pub struct Passes<'a> {
    tracker: &'a mut BeatRangeTracker,
    /// The transport of the piece after this one.
    next: &'a Transport,
    /// The transport in force at `cursor`, and the frame the next one takes its place.
    piece: Option<(&'a Transport, Frame)>,
    cursor: Frame,
    end: Frame,
    /// The first frame of this piece.
    from: Frame,
    /// The frame of this piece on which the song was moved.
    moved: Option<Frame>,
    /// The loop in force before this piece.
    loop_before: Option<LoopRegion>,
    /// The first frame that was not followed, while inside a pass.
    missed: Option<Frame>,
    /// The end was reached by the frame the pass just begun is on, so it takes that frame and no
    /// more.
    is_reached: bool,
}

impl Passes<'_> {
    /// Ends the pass the tracker is in on `frame`.
    fn finish(&mut self, frame: Frame, end: PassEnd) -> Pass {
        self.tracker.ends_from = None;
        self.is_reached = false;
        self.cursor = frame;
        Pass::Ended { frame, end }
    }
}

impl Iterator for Passes<'_> {
    type Item = Pass;

    fn next(&mut self) -> Option<Pass> {
        if let Some(frame) = self.missed.take() {
            // `cursor` stays on the first frame given.
            self.tracker.ends_from = None;
            return Some(Pass::Ended {
                frame,
                end: PassEnd::Missed,
            });
        }
        loop {
            let Some((transport, until)) = self.piece else {
                if self.cursor >= self.end {
                    return None;
                }
                let transport = self.next.at(self.cursor);
                let mut until = self.end;
                if let Some((frame, next)) = transport.next_change()
                    && frame < self.end
                {
                    (until, self.next) = (frame, next);
                }
                self.piece = Some((transport, until));
                let locate_id = transport.locate_id();
                let last = self.tracker.locate_id.replace(locate_id);
                self.moved = last.filter(|last| *last != locate_id).map(|_| self.cursor);
                self.from = self.cursor;
                let region = transport.loop_region();
                self.loop_before = core::mem::replace(&mut self.tracker.loop_region, region);
                if matches!(transport.playback(), Playback::Stopped { .. }) {
                    self.tracker.begins_on = None;
                    if self.tracker.is_inside() {
                        return Some(self.finish(self.cursor, PassEnd::Stopped));
                    }
                }
                continue;
            };
            let is_playing = matches!(transport.playback(), Playback::Playing { .. });
            if is_playing && let Some(ends_from) = self.tracker.ends_from {
                let ends_from = ends_from.max(self.cursor);
                let jumped = transport.jumps_between(ends_from, until);
                let jump = jumped.frames().first().copied();
                // A change on this frame: the song got here under the transport before, which
                // has said what was reached.
                let changed = jump.filter(|jump| *jump == self.from);
                // A loop that ends where the range does completes it on the frame it wraps, and
                // what is queued for that frame does not take that back.
                let region = transport.loop_region();
                let wraps =
                    region.map(LoopRegion::end) == self.tracker.end && has_jump(transport, until);
                let reached = if self.is_reached {
                    Some(ends_from)
                } else {
                    let end = self.tracker.end.and_then(|beat| {
                        let frame = transport.next_frame_at(beat, ends_from);
                        frame.filter(|frame| *frame <= until)
                    });
                    end.filter(|frame| Some(*frame) != changed)
                };
                let reached = reached.or((jump.is_none() && wraps).then_some(until));
                match (reached, jump) {
                    (Some(reached), jump) if jump.is_none_or(|jump| reached <= jump) => {
                        self.tracker.reached_on = Some(reached);
                        return Some(self.finish(reached, PassEnd::Reached));
                    }
                    (_, Some(jump)) => {
                        // The end of a loop is never played: the wrap stands for it. What
                        // wraps is what was in force up to the frame.
                        let region = match changed {
                            Some(_) => self.loop_before,
                            None => region,
                        };
                        let end = if self.moved == Some(jump) {
                            PassEnd::Moved
                        } else if region.map(LoopRegion::end) == self.tracker.end {
                            PassEnd::Reached
                        } else {
                            PassEnd::Looped
                        };
                        return Some(self.finish(jump, end));
                    }
                    _ => {}
                }
            } else if is_playing {
                let tracker = &mut *self.tracker;
                let found = tracker.find_start(transport, self.cursor, until, self.moved);
                tracker.begins_on = None;
                match found {
                    Some(frame) if frame < until => {
                        tracker.ends_from = Some(frame + Samples::new(1));
                        // A pass takes one frame at least, though its end is on the first.
                        self.is_reached = tracker.end.is_some_and(|end| {
                            transport.position_at(frame).beat >= end
                                || transport.next_frame_at(end, frame) == Some(frame)
                        });
                        tracker.has_begun = true;
                        tracker.reached_on = None;
                        self.cursor = frame;
                        return Some(Pass::Began { frame });
                    }
                    // A change on this frame can move the song before it gets there.
                    found => tracker.begins_on = found,
                }
            }
            self.piece = None;
            self.cursor = until;
        }
    }
}

impl FusedIterator for Passes<'_> {}

impl Drop for Passes<'_> {
    fn drop(&mut self) {
        while self.next().is_some() {}
    }
}
