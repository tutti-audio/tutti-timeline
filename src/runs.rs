//! A span of frames cut into stretches in which the position moves evenly.

use crate::transport::{Anchor, Jumps, Laps, Transport};
use core::iter::FusedIterator;
use core::ops::Range;
use tutti_tempo::{FRAME_TOLERANCE, TempoView, Transition};
use tutti_units::{Beat, BeatDuration, Frame, Seconds};

/// The frames between two cuts inside a tempo ramp.
const RAMP_GRID: u64 = 64;

/// A stretch of frames over which the song position moves evenly.
///
/// It has no jump and lies in one segment of the tempo map, and its beat and seconds grow by the
/// same amount on each frame. So a player can work out one start and one step, instead of asking
/// for every frame. [`Transport::runs`] and [`RunCursor::runs`] give them.
///
/// # Examples
///
/// At 120 BPM a frame is 1/24 000 of a beat, and 1/48 000 of a second:
///
/// ```
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, Frame, Seconds};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
///
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = transport.with_playback(playing)?;
/// let run = transport.runs(Frame::ZERO..Frame::new(512)).next().unwrap();
///
/// assert_eq!(run.frames(), Frame::ZERO..Frame::new(512));
/// assert_eq!(run.beat_at(Frame::new(240)), Beat::new(0.01));
/// assert_eq!(run.seconds_at(Frame::new(480)), Seconds::new(0.01));
/// assert!((run.beats_per_frame().get() - 1.0 / 24_000.0).abs() < 1e-12);
/// assert_eq!(run.seconds_per_frame(), Seconds::new(1.0 / 48_000.0));
/// # Ok::<(), tutti_timeline::NotFinite>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    start: Frame,
    end: Frame,
    jumped: bool,
    beat: Beat,
    beats: BeatDuration,
    seconds: Seconds,
    seconds_step: Seconds,
}

impl Run {
    /// Returns the frames of the run, which are never empty.
    #[must_use]
    pub fn frames(&self) -> Range<Frame> {
        self.start..self.end
    }

    /// Returns `true` if the position jumps on the run's first frame: it does not follow on from
    /// the frame before.
    #[must_use]
    pub fn jumped(&self) -> bool {
        self.jumped
    }

    /// Returns the position in beats on `frame`.
    ///
    /// A frame outside the run is read on the same straight line.
    ///
    /// See [`Run`](Self#examples) for an example.
    #[must_use]
    pub fn beat_at(&self, frame: Frame) -> Beat {
        self.beat + self.beats * self.after(frame)
    }

    /// Returns the time in seconds from beat 0 to the position on `frame`, by the tempo map.
    ///
    /// A frame outside the run is read on the same straight line.
    ///
    /// See [`Run`](Self#examples) for an example.
    #[must_use]
    pub fn seconds_at(&self, frame: Frame) -> Seconds {
        self.seconds + self.seconds_step * self.after(frame)
    }

    /// Returns how far the beat moves in one frame, or zero while stopped.
    #[must_use]
    pub fn beats_per_frame(&self) -> BeatDuration {
        self.beats
    }

    /// Returns how far the seconds move in one frame: the length of a frame while playing, and zero
    /// while stopped.
    #[must_use]
    pub fn seconds_per_frame(&self) -> Seconds {
        self.seconds_step
    }

    /// The frames from the run's first to `frame`.
    fn after(&self, frame: Frame) -> f64 {
        (i128::from(frame.get()) - i128::from(self.start.get())) as f64
    }
}

/// An iterator over the [`Run`]s of a span, in order, with no gap or overlap.
///
/// # Where a run ends
///
/// - Before a frame on which the position jumps: a loop wrap, or the seek that made the snapshot.
/// - Before the first frame at or after a point of the tempo map.
/// - Inside a tempo ramp (a gradual change of tempo), every 64 frames counted from the
///   [`roll_frame`](Transport::roll_frame).
/// - Before the frame playback counts from. The frames before it read as that one, and make one
///   run that does not move.
///
/// # How exact it is
///
/// On the first and last frame of a run the beat is exactly what
/// [`Transport::position_at`] reads. Between them it lies on a straight line, which is exact at a
/// constant tempo. In a ramp it is off by less than one frame, for any ramp between 60 and 240 BPM
/// lasting 0.1 s or more, at 16 kHz or higher. The seconds are exact on every frame.
///
/// There is at most one run per frame, each takes a bounded number of steps, and nothing
/// allocates.
#[derive(Clone, Debug)]
pub struct Runs<'a> {
    transport: &'a Transport,
    view: TempoView<'a>,
    anchor: Option<Anchor>,
    laps: Option<Laps>,
    /// The beat a position that does not play stays on.
    stopped: Beat,
    /// The frame the grid of a ramp is counted from.
    roll: Option<Frame>,
    next: u64,
    end: u64,
    /// Whether the next run is the first, and what it then says of a jump.
    first: Option<bool>,
    /// The frame of a seek to cut and flag inside the span.
    seek: Option<Frame>,
}

/// Reads span after span, and reports a jump made by a new snapshot between two of them.
///
/// [`Transport::runs`] sees only one snapshot, so it cannot tell that the position moved when you
/// were handed a new one. A `RunCursor` keeps the last jump count it read, and flags the first run
/// after such a change.
///
/// # Examples
///
/// Only the cursor sees that a new snapshot moved the position:
///
/// ```
/// use tutti_timeline::{Playback, RunCursor, Transport};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// use tutti_timeline::{At, Command, Machine};
///
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let mut machine = Machine::new(transport.with_playback(playing)?);
/// let mut cursor = RunCursor::default();
/// let first = Frame::ZERO..Frame::new(512);
/// assert!(!cursor.runs(machine.transport(), first).next().unwrap().jumped());
///
/// // A seek, applied between two blocks.
/// let seek = Command::Seek { to: Beat::new(8.0), at: At::NextBlock };
/// machine.command(seek, Frame::new(512))?;
/// machine.advance(Frame::new(512));
/// let next = Frame::new(600)..Frame::new(1_024);
/// assert!(!machine.transport().runs(next.clone()).next().unwrap().jumped());
/// assert!(cursor.runs(machine.transport(), next).next().unwrap().jumped());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunCursor {
    /// The count at the last frame of the span before.
    seen: Option<Jumps>,
}

impl RunCursor {
    /// Returns the runs of `span`, which follows the span given before.
    ///
    /// The first run [jumped](Run::jumped) when the jump count on its first frame differs from the
    /// one on the last frame of the span before. That is a wrap there, or a new snapshot with a
    /// seek. The first span a cursor reads reports no jump on its first frame. Later runs of a span
    /// jumped where the loop wraps.
    ///
    /// An empty span has no run and is not remembered. The count is read by this call, not while
    /// you iterate. Queued changes are not applied: cut the span with [`Transport::spans`] first.
    ///
    /// See [`RunCursor`](Self#examples) for an example.
    pub fn runs<'a>(&mut self, transport: &'a Transport, span: Range<Frame>) -> Runs<'a> {
        let mut runs = Runs::new(transport, span.clone());
        if runs.next < runs.end {
            let jumped = self
                .seen
                .is_some_and(|seen| seen != runs.jumps_at(runs.next));
            runs.first = Some(jumped);
            runs.seek = None;
            self.seen = Some(runs.jumps_at(runs.end - 1));
        }
        runs
    }
}

impl Transport {
    /// Returns the [`Run`]s of `span`: its frames cut where the position stops moving evenly.
    ///
    /// A run [jumped](Run::jumped) where [`jumps_between`](Self::jumps_between) lists a jump. If
    /// you read one span after another and need to see a jump made by a new snapshot, keep a
    /// [`RunCursor`]. Queued changes are not applied: cut the span with [`spans`](Self::spans)
    /// first.
    ///
    /// # Examples
    ///
    /// A loop wrap on frame 96 000 splits the span in two:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{LoopRegion, Playback, Transport};
    /// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
    ///     .with_playback(playing)?
    ///     .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(4.0)))?;
    ///
    /// let mut runs = transport.runs(Frame::new(95_900)..Frame::new(96_100));
    /// let before = runs.next().unwrap();
    /// let after = runs.next().unwrap();
    /// assert_eq!(before.frames(), Frame::new(95_900)..Frame::new(96_000));
    /// assert!(after.jumped());
    /// assert_eq!(after.beat_at(Frame::new(96_000)), Beat::ZERO);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn runs(&self, span: Range<Frame>) -> Runs<'_> {
        let mut runs = Runs::new(self, span.clone());
        let next = Frame::new(span.start.get().saturating_add(1));
        runs.first = Some(self.jumps_between(span.start, next).total() > 0);
        runs
    }
}

impl<'a> Runs<'a> {
    fn new(transport: &'a Transport, span: Range<Frame>) -> Self {
        let anchor = transport.anchor();
        let mut view = transport.tempo_map().view(transport.sample_rate());
        let laps = anchor.and_then(|anchor| transport.laps(&mut view, anchor));
        Self {
            transport,
            view,
            anchor,
            laps,
            stopped: transport.stopped_beat(),
            roll: transport.roll_frame(),
            next: span.start.get(),
            end: span.end.get().max(span.start.get()),
            first: None,
            seek: transport.jumped_at(),
        }
    }

    /// The wraps at or before the frame.
    fn wraps_at(&self, frame: u64) -> u64 {
        match (self.anchor, self.laps) {
            (Some(anchor), Some(laps)) => laps.wraps(frame.saturating_sub(anchor.since.get())),
            _ => 0,
        }
    }

    /// The jump count [`Transport::position_at`] reads on the frame.
    fn jumps_at(&self, frame: u64) -> Jumps {
        self.transport.jumps_after(self.wraps_at(frame))
    }

    /// A run that stays on `beat`.
    fn still(&mut self, frames: Range<u64>, jumped: bool, beat: Beat) -> Run {
        Run {
            start: Frame::new(frames.start),
            end: Frame::new(frames.end),
            jumped,
            beat,
            beats: BeatDuration::new(0.0),
            seconds: self.view.seconds_at(beat),
            seconds_step: Seconds::new(0.0),
        }
    }

    /// The run from `frame`, ending at `end` at the latest, of a position playing from
    /// `anchor`, which `frame` is not before.
    fn moving(&mut self, anchor: Anchor, frame: u64, mut end: u64, jumped: bool) -> Run {
        let since = anchor.since.get();
        let u = frame - since;
        let wraps = self.wraps_at(frame);
        // The beat this lap counts from, and how far after `since` it was there.
        let (origin, lap) = match (self.laps, anchor.region) {
            (Some(laps), Some(region)) if wraps > 0 => (region.start(), laps.start(wraps)),
            _ => (anchor.from, 0.0),
        };
        if let Some(laps) = self.laps {
            // Past 2^53 frames the rounding can put the next wrap on a frame that is over.
            let wrap = since.saturating_add(laps.wrap(wraps + 1));
            end = end.min(wrap.max(frame + 1));
        }
        let offset = (u as f64 - lap).max(0.0);
        let rate = self.transport.sample_rate().get();
        let base = self.view.seconds_at(origin);
        // The segment in force: a point within the frame tolerance of this frame is on it.
        let on = self
            .view
            .beat_at_seconds(base + Seconds::new((offset + 2.0 * FRAME_TOLERANCE) / rate));
        let map = self.transport.tempo_map();
        if let Some(point) = map.point_after(on)
            && let Some(at) =
                self.transport
                    .reaches(&mut self.view, anchor, point, Frame::new(frame + 1))
        {
            end = end.min(at.get());
        }
        if ramps(self.transport, on) {
            let roll = self.roll.map_or(since, Frame::get);
            let past = frame.saturating_sub(roll) % RAMP_GRID;
            end = end.min(frame.saturating_add(RAMP_GRID - past));
        }
        let beat = self.transport.beat_from(&mut self.view, origin, offset);
        // The line through the first and the last frame; a run of one frame takes the slope to
        // the next.
        let last = end - 1;
        let (to, over) = if last > frame {
            (
                ((last - since) as f64 - lap).max(0.0),
                (last - frame) as f64,
            )
        } else {
            (offset + 1.0, 1.0)
        };
        let there = self.transport.beat_from(&mut self.view, origin, to);
        Run {
            start: Frame::new(frame),
            end: Frame::new(end),
            jumped,
            beat,
            beats: (there - beat) / over,
            seconds: base + Seconds::new(offset / rate),
            seconds_step: Seconds::new(1.0 / rate),
        }
    }
}

impl Iterator for Runs<'_> {
    type Item = Run;

    fn next(&mut self) -> Option<Run> {
        let frame = self.next;
        if frame >= self.end {
            return None;
        }
        let jumped = match self.first.take() {
            Some(first) => first,
            None => {
                self.seek == Some(Frame::new(frame))
                    || (frame > 0 && self.wraps_at(frame) != self.wraps_at(frame - 1))
            }
        };
        let mut end = self.end;
        if let Some(seek) = self.seek.map(Frame::get)
            && seek > frame
        {
            end = end.min(seek);
        }
        let run = match self.anchor {
            None => self.still(frame..end, jumped, self.stopped),
            Some(anchor) if frame < anchor.since.get() => {
                self.still(frame..end.min(anchor.since.get()), jumped, anchor.from)
            }
            Some(anchor) => self.moving(anchor, frame, end, jumped),
        };
        self.next = run.end.get();
        Some(run)
    }
}

impl FusedIterator for Runs<'_> {}

/// Whether the tempo glides at `beat`.
fn ramps(transport: &Transport, beat: Beat) -> bool {
    let points = transport.tempo_map().points();
    // Before beat 0 the map holds the first tempo.
    let Some(index) = points.partition_point(|p| p.beat <= beat).checked_sub(1) else {
        return false;
    };
    let from = points[index];
    match from.transition {
        Transition::Step => false,
        Transition::RampTime { end } | Transition::RampBeats { end } => end
            .or_else(|| points.get(index + 1).map(|next| next.tempo))
            .is_some_and(|to| to != from.tempo),
    }
}
