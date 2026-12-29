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
/// it, or by a play, a seek or a loop wrap that lands on it or less than a frame after it. After
/// that, each lap of a loop that lands inside the range begins another, even past the start. A
/// range with no start begins as soon as playback runs before its end, and one with no end goes on
/// until a jump or a stop.
///
/// A pass ends on the first of: the end of the range, a jump, or a stop. A range that ends where
/// a loop does reaches its end on each wrap, whatever is queued for that frame. So does one that
/// ends less than a frame before the loop does. A pass takes at least one frame.
///
/// A start less than a frame before the end of a loop is reached only on a lap in which a frame
/// falls on it or after it. On the other laps the song goes back first, and no pass begins.
///
/// Frames that do not follow on from the last ones end a pass too, with [`PassEnd::Missed`].
#[derive(Clone, Debug)]
pub struct BeatRangeTracker {
    beats: Beats,
    state: State,
    /// What was followed last, or `None` before any frame.
    edge: Option<Edge>,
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
        (is_finite && !is_empty).then_some(Self {
            beats: Beats { start, end },
            state: State::NEW,
            edge: None,
        })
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
        (self.state, self.edge) = (State::NEW, None);
    }

    /// Returns the beat the range starts on, or `None` if it has no start.
    #[must_use]
    pub fn start(&self) -> Option<Beat> {
        self.beats.start
    }

    /// Returns the beat the range ends on, or `None` if it has no end.
    #[must_use]
    pub fn end(&self) -> Option<Beat> {
        self.beats.end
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
        // Frames that are none say nothing of where the next ones start.
        if !frames.is_empty() {
            match &mut self.edge {
                Some(edge) => {
                    if edge.next_frame != frames.start {
                        (self.state, missed) = self.state.miss(edge.next_frame);
                    }
                    edge.next_frame = frames.end;
                }
                None => self.edge = Some(Edge::new(transport.at(frames.start), frames.end)),
            }
        }
        Passes {
            beats: self.beats,
            state: &mut self.state,
            missed,
            left: None,
            stretches: Stretches {
                edge: self.edge.as_mut(),
                next: transport,
                piece: None,
                cursor: frames.start,
                end: frames.end,
            },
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
        matches!(self.state, State::Inside { .. })
    }
}

/// What the stretches of one span need of the frames before it.
#[derive(Clone, Copy, Debug)]
struct Edge {
    /// The frame after the newest one given.
    next_frame: Frame,
    /// The id of the last move of the newest transport followed. It stays across frames that are
    /// left out, so a move made in them is still a move.
    locate_id: LocateId,
    /// The loop of the newest transport followed, which is the one that wraps on the frame the
    /// next transport takes its place.
    loop_region: Option<LoopRegion>,
}

impl Edge {
    /// Before the first frame: `transport` has moved nothing and follows no other loop.
    fn new(transport: &Transport, next_frame: Frame) -> Self {
        Self {
            next_frame,
            locate_id: transport.locate_id(),
            loop_region: transport.loop_region(),
        }
    }
}

/// How the song comes to the first frame of a [`Stretch`].
#[derive(Clone, Copy, Debug)]
enum Begins {
    /// It plays on: there is no jump.
    PlayingOn,
    /// A loop takes it back. `region_end` is where the loop that wrapped ends.
    Wrapped { region_end: Option<Beat> },
    /// Something asked for takes it elsewhere while it plays.
    Moved,
    /// It does not play.
    Stopped,
}

/// Frames in which playing goes on without a jump, under one transport.
#[derive(Clone, Debug)]
struct Stretch<'a> {
    transport: &'a Transport,
    /// Empty only in what is left after a pass began on the last frame.
    frames: Range<Frame>,
    begins: Begins,
    /// Whether the song under `transport` jumps on `frames.end`, the frame after these.
    wraps_after: bool,
}

impl Stretch<'_> {
    /// Whether the song jumps onto the first frame.
    fn is_jumped_to(&self) -> bool {
        matches!(self.begins, Begins::Wrapped { .. } | Begins::Moved)
    }

    /// What is left of these frames from `frame` on, which playing comes to without a jump.
    fn playing_on_from(self, frame: Frame) -> Self {
        Self {
            frames: frame..self.frames.end,
            begins: Begins::PlayingOn,
            ..self
        }
    }
}

/// Cuts a span of frames into its [`Stretch`]es, one at a time.
#[derive(Debug)]
struct Stretches<'a> {
    /// `None` if no frame was ever given.
    edge: Option<&'a mut Edge>,
    /// The transport of the piece after this one.
    next: &'a Transport,
    /// The transport in force at `cursor`, and the frame the next one takes its place, while
    /// part of the piece is left.
    piece: Option<(&'a Transport, Frame)>,
    cursor: Frame,
    end: Frame,
}

impl<'a> Iterator for Stretches<'a> {
    type Item = Stretch<'a>;

    fn next(&mut self) -> Option<Stretch<'a>> {
        let edge = self.edge.as_deref_mut()?;
        let first = self.cursor;
        if first >= self.end {
            return None;
        }
        let (transport, until, begins) = match self.piece {
            // A piece is cut only where a loop wraps.
            Some((transport, until)) => {
                let region_end = transport.loop_region().map(LoopRegion::end);
                (transport, until, Begins::Wrapped { region_end })
            }
            None => {
                let transport = self.next.at(first);
                let mut until = self.end;
                if let Some((frame, next)) = transport.next_change()
                    && frame < self.end
                {
                    (until, self.next) = (frame, next);
                }
                let locate_id = transport.locate_id();
                let is_moved = core::mem::replace(&mut edge.locate_id, locate_id) != locate_id;
                let before = core::mem::replace(&mut edge.loop_region, transport.loop_region());
                let begins = match transport.playback() {
                    Playback::Stopped { .. } => Begins::Stopped,
                    Playback::Playing { .. } if !has_jump(transport, first) => Begins::PlayingOn,
                    Playback::Playing { .. } if is_moved => Begins::Moved,
                    Playback::Playing { .. } => Begins::Wrapped {
                        region_end: before.map(LoopRegion::end),
                    },
                };
                (transport, until, begins)
            }
        };
        let wrap = match begins {
            Begins::Stopped => None,
            // Only the first of the jumps left, so each costs the same.
            _ => transport
                .jumps_between(first + Samples::new(1), until)
                .frames()
                .first()
                .copied(),
        };
        let end = wrap.unwrap_or(until);
        self.piece = wrap.map(|_| (transport, until));
        self.cursor = end;
        Some(Stretch {
            transport,
            frames: first..end,
            begins,
            wraps_after: wrap.is_some() || has_jump(transport, until),
        })
    }
}

fn has_jump(transport: &Transport, frame: Frame) -> bool {
    let next = frame + Samples::new(1);
    transport.jumps_between(frame, next).total() > 0
}

/// What the tracker knows, while outside, of a frame it may still come to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marked {
    Nothing,
    /// Playing got to the start beat on this frame, under the transport before it: a pass begins
    /// there unless the song jumps or stops.
    Start(Frame),
    /// The last pass reached the end on this frame: only a jump there begins another.
    End(Frame),
}

impl Marked {
    fn without_start(self) -> Self {
        match self {
            Self::Start(_) => Self::Nothing,
            other => other,
        }
    }
}

/// Where the tracker is after the frames followed so far.
#[derive(Clone, Copy, Debug)]
enum State {
    Outside {
        /// There was a pass, so a later lap may begin one past the start.
        has_begun: bool,
        marked: Marked,
    },
    Inside {
        /// The frame the pass began on got to the end too. A pass takes one frame at least, so
        /// it reaches the end on the next.
        is_reached: bool,
    },
}

impl State {
    const NEW: Self = Self::Outside {
        has_begun: false,
        marked: Marked::Nothing,
    };

    /// Outside, after a pass that something other than its end beat ended.
    const LEFT: Self = Self::Outside {
        has_begun: true,
        marked: Marked::Nothing,
    };

    /// The frames given do not start on `expected`, where the last ones ended.
    fn miss(self, expected: Frame) -> (Self, Option<Pass>) {
        match self {
            Self::Inside { .. } => (Self::LEFT, Some(ended(expected, PassEnd::Missed))),
            outside @ Self::Outside { .. } => (outside, None),
        }
    }
}

fn ended(frame: Frame, end: PassEnd) -> Pass {
    Pass::Ended { frame, end }
}

/// The range of beats, which says what a stretch does to a tracker.
#[derive(Clone, Copy, Debug)]
struct Beats {
    start: Option<Beat>,
    end: Option<Beat>,
}

impl Beats {
    /// Follows `stretch` as far as the first thing to say of it. Returns the state there, what
    /// is said, and what is left of the stretch to follow from that state.
    ///
    /// | state   | the stretch begins | said, and why | left to follow |
    /// |---------|--------------------|---------------|----------------|
    /// | inside  | playing on         | Reached, on the first frame playing gets to the end beat, or on the frame after the stretch if a loop that ends on the end beat wraps there. Else nothing | from that frame on, playing on |
    /// | inside  | with a wrap        | Reached if the loop that wrapped ends on the end beat, else Looped | all of it |
    /// | inside  | with a move        | Moved | all of it |
    /// | inside  | stopped            | Stopped | nothing |
    /// | outside | playing on         | Began, on the frame playing gets to the start beat | from the frame after, playing on |
    /// | outside | with a wrap        | Began, as for playing on, or on the first frame if there was a pass and it lands in the range | the same |
    /// | outside | with a move        | Began, as for playing on: a move onto a frame is no lap, so past the start it begins none | the same |
    /// | outside | stopped            | nothing | nothing |
    ///
    /// A pass ends on the first frame of a stretch that wraps, moves or stops. Frames left out
    /// before a stretch are [`State::miss`].
    ///
    /// On equal frames:
    ///
    /// - Playing gets to the end beat on the frame after a stretch: that is Reached, whatever
    ///   begins there. So a move, a stop or a wrap on that frame finds the tracker outside.
    /// - Playing gets to the start beat there: the pass begins on it if the next stretch plays on
    ///   ([`Marked::Start`]). If that one jumps, it says for itself where the song is.
    /// - The frame that reached the end begins no pass unless the song jumps there
    ///   ([`Marked::End`]).
    /// - Playing can get to the start beat on the frame of a wrap, in the last frame of the loop.
    ///   The song is not there but at the start of the loop, so no pass begins.
    /// - A play, a seek or a wrap that lands less than a frame after the start beat is on it.
    /// - A pass takes one frame at least, though its end is reached on its first
    ///   (`is_reached`). Playing can get to the end on the frame of a wrap: that ends the lap
    ///   before, and the one that lands in the range goes on to the end of its own.
    fn follow<'a>(
        self,
        state: State,
        stretch: Stretch<'a>,
    ) -> (State, Option<Pass>, Option<Stretch<'a>>) {
        let (first, after) = (stretch.frames.start, stretch.frames.end);
        match (state, stretch.begins) {
            (State::Inside { is_reached }, Begins::PlayingOn) => {
                let reached = if is_reached {
                    Some(first)
                } else {
                    self.find_end(&stretch)
                };
                let Some(frame) = reached else {
                    return (State::Inside { is_reached }, None, None);
                };
                let marked = Marked::End(frame);
                let state = State::Outside {
                    has_begun: true,
                    marked,
                };
                // The start can come round again after a pass that began where the stretch did.
                let left = (frame < after).then(|| stretch.playing_on_from(frame));
                (state, Some(ended(frame, PassEnd::Reached)), left)
            }
            (State::Inside { .. }, Begins::Wrapped { region_end }) => {
                // The end of a loop is never played: the wrap stands for it.
                let end = if region_end == self.end {
                    PassEnd::Reached
                } else {
                    PassEnd::Looped
                };
                (State::LEFT, Some(ended(first, end)), Some(stretch))
            }
            (State::Inside { .. }, Begins::Moved) => (
                State::LEFT,
                Some(ended(first, PassEnd::Moved)),
                Some(stretch),
            ),
            (State::Inside { .. }, Begins::Stopped) => {
                (State::LEFT, Some(ended(first, PassEnd::Stopped)), None)
            }
            (State::Outside { has_begun, marked }, Begins::Stopped) => {
                let marked = marked.without_start();
                (State::Outside { has_begun, marked }, None, None)
            }
            (State::Outside { has_begun, marked }, _) => {
                match self.find_start(has_begun, marked, &stretch) {
                    Some(frame) if frame < after => {
                        let is_reached = self.is_end_reached_on(frame, &stretch);
                        let left = stretch.playing_on_from(frame + Samples::new(1));
                        let state = State::Inside { is_reached };
                        (state, Some(Pass::Began { frame }), Some(left))
                    }
                    found => {
                        let marked = found.map_or(marked.without_start(), Marked::Start);
                        (State::Outside { has_begun, marked }, None, None)
                    }
                }
            }
        }
    }

    /// Whether a pass that begins on `frame` of `stretch` has reached the end on it.
    fn is_end_reached_on(self, frame: Frame, stretch: &Stretch<'_>) -> bool {
        let Some(end) = self.end else {
            return false;
        };
        let beat = stretch.transport.position_at(frame).beat;
        let is_jumped_to = frame == stretch.frames.start && stretch.is_jumped_to();
        // A jump that lands in the range, or less than a frame before it, has the end before it:
        // what got to the end on this frame was playing before the jump.
        let transport = stretch.transport;
        let is_start_near = |start| beat >= start || transport.frames_between(beat, start) < 1.0;
        if is_jumped_to && beat < end && self.start.is_none_or(is_start_near) {
            return false;
        }
        beat >= end || stretch.transport.next_frame_at(end, frame) == Some(frame)
    }

    /// The frame of `stretch`, or the one after it, on which a pass that is inside reaches the
    /// end.
    fn find_end(self, stretch: &Stretch<'_>) -> Option<Frame> {
        let (transport, after) = (stretch.transport, stretch.frames.end);
        let played = self.end.and_then(|beat| {
            let frame = transport.next_frame_at(beat, stretch.frames.start);
            frame.filter(|frame| *frame <= after)
        });
        let loop_end = transport.loop_region().map(LoopRegion::end);
        let wrapped = (stretch.wraps_after && loop_end == self.end).then_some(after);
        played.or(wrapped)
    }

    /// Whether the song, which lands on `beat` on `frame`, lands less than a frame after the start.
    /// No frame falls between the two, so the start counts as reached.
    fn is_start_just_before(
        self,
        start: Beat,
        beat: Beat,
        frame: Frame,
        transport: &Transport,
    ) -> bool {
        // On the frame of a wrap a change can take the song elsewhere than the loop says.
        let here = transport.position_at(frame).beat;
        start <= beat
            && self.end.is_none_or(|end| beat < end)
            && transport.frames_between(start, beat) < 1.0
            && transport.frames_between(beat, here).abs() < 1.0
    }

    /// The first frame of a playing `stretch`, or the one after it, on which a pass begins.
    fn find_start(self, has_begun: bool, marked: Marked, stretch: &Stretch<'_>) -> Option<Frame> {
        let transport = stretch.transport;
        let Playback::Playing { since, from } = transport.playback() else {
            return None;
        };
        let (first, after) = (stretch.frames.start, stretch.frames.end);
        let is_jumped_to = stretch.is_jumped_to();
        let is_jump =
            |frame| (frame == first && is_jumped_to) || (frame == after && stretch.wraps_after);
        let may_begin = |frame| marked != Marked::End(frame) || is_jump(frame);
        let is_before_end = |beat| self.end.is_none_or(|end| beat < end);
        let Some(start) = self.start else {
            let frame = since.max(first);
            let begins = frame < after
                && may_begin(frame)
                && is_before_end(transport.position_at(frame).beat);
            return begins.then_some(frame);
        };
        // A later lap of a loop need not pass the start to be inside the range.
        if has_begun && matches!(stretch.begins, Begins::Wrapped { .. }) {
            let beat = transport.position_at(first).beat;
            if beat >= start && is_before_end(beat) {
                return Some(first);
            }
        }
        if marked == Marked::Start(first) && !is_jumped_to {
            return Some(first);
        }
        let lands_on = match stretch.begins {
            Begins::Wrapped { .. } => transport.loop_region().map(LoopRegion::start),
            _ => (since == first).then_some(from),
        };
        if let Some(beat) = lands_on
            && may_begin(first)
            && self.is_start_just_before(start, beat, first, transport)
        {
            return Some(first);
        }
        // Reached means less than one frame behind the song, at the tempo of this stretch. So a
        // tempo many times faster can count a start that the song passed just before the change.
        let reach = |from| {
            let frame = transport.next_frame_at(start, from);
            frame.filter(|frame| *frame <= after)
        };
        // Playing came to the start in the last frame of a loop, and the song jumped before that
        // frame was heard: from there it is a whole lap to the start.
        let is_jumped_over = is_jumped_to
            && transport.frames_between(transport.position_at(first).beat, start) >= 1.0;
        match reach(first) {
            Some(frame) if !may_begin(frame) || (frame == first && is_jumped_over) => {
                reach(frame + Samples::new(1))
            }
            frame => frame,
        }
    }
}

/// The passes of one span of frames, from [`BeatRangeTracker::follow`].
#[derive(Debug)]
#[must_use = "iterators are lazy, though dropping this one follows the whole span"]
pub struct Passes<'a> {
    beats: Beats,
    state: &'a mut State,
    /// The end of a pass the tracker was in, if frames were left out before these.
    missed: Option<Pass>,
    /// What is left of the newest stretch.
    left: Option<Stretch<'a>>,
    stretches: Stretches<'a>,
}

impl Iterator for Passes<'_> {
    type Item = Pass;

    fn next(&mut self) -> Option<Pass> {
        if let Some(pass) = self.missed.take() {
            return Some(pass);
        }
        loop {
            let stretch = match self.left.take() {
                Some(stretch) => stretch,
                None => self.stretches.next()?,
            };
            let (state, said, left) = self.beats.follow(*self.state, stretch);
            (*self.state, self.left) = (state, left);
            if said.is_some() {
                return said;
            }
        }
    }
}

impl FusedIterator for Passes<'_> {}

impl Drop for Passes<'_> {
    fn drop(&mut self) {
        while self.next().is_some() {}
    }
}
