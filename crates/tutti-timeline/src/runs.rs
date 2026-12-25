//! A span cut into runs: stretches in which the position moves evenly.

use crate::transport::{Anchor, Jumps, Laps, Transport};
use core::iter::FusedIterator;
use core::ops::Range;
use tutti_tempo::{FRAME_TOLERANCE, TempoView, Transition};
use tutti_units::{Beat, BeatDuration, Frame, Seconds};

/// The frames between two cuts inside a tempo ramp.
const RAMP_GRID: u64 = 64;

/// A stretch of frames over which the song position moves evenly: it has no jump, it lies in
/// one segment of the tempo map, and both its beat and its seconds are linear in frames.
///
/// [`Transport::runs`] and [`RunCursor::runs`] give them.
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
    /// Returns the frames of the run, never empty.
    #[must_use]
    pub fn frames(&self) -> Range<Frame> {
        self.start..self.end
    }

    /// Returns whether the position jumps on the run's first frame: it does not follow on from
    /// the frame before.
    #[must_use]
    pub fn jumped(&self) -> bool {
        self.jumped
    }

    /// Returns the beat at `frame`, on the line the run moves along. A frame outside the run
    /// is read on the same line.
    #[must_use]
    pub fn beat_at(&self, frame: Frame) -> Beat {
        self.beat + self.beats * self.after(frame)
    }

    /// Returns the seconds of the tempo map at `frame`: the time from beat 0 to the position,
    /// on the line the run moves along. A frame outside the run is read on the same line.
    #[must_use]
    pub fn seconds_at(&self, frame: Frame) -> Seconds {
        self.seconds + self.seconds_step * self.after(frame)
    }

    /// Returns how far the beat moves in a frame: zero while the position stays.
    #[must_use]
    pub fn beats_per_frame(&self) -> BeatDuration {
        self.beats
    }

    /// Returns how far the seconds of the tempo map move in a frame: the length of a frame
    /// while the position moves, and zero while it stays.
    #[must_use]
    pub fn seconds_per_frame(&self) -> Seconds {
        self.seconds_step
    }

    /// The frames from the run's first to `frame`.
    fn after(&self, frame: Frame) -> f64 {
        (i128::from(frame.get()) - i128::from(self.start.get())) as f64
    }
}

/// The [`Run`]s of a span, in order; they cover it without gap or overlap.
///
/// A run ends
///
/// - before a frame on which the position jumps: a loop wrap, or the seek that made the
///   snapshot;
/// - before the first frame at or after a point of the tempo map;
/// - inside a tempo ramp, every 64 frames counted from the
///   [`roll_frame`](Transport::roll_frame);
/// - before the frame playback counts from, where the frames before it (which read as that
///   one) are one run that does not move.
///
/// The beat of a run is exact on its first and its last frame: it is what
/// [`Transport::position_at`] reads there. Between them it is on the straight line, which is
/// exact at a constant tempo. In a ramp it is off by less than one frame for any ramp between
/// 60 and 240 BPM lasting 0.1 s or more, at a sample rate of 16 kHz or higher. The seconds
/// are exact on every frame.
///
/// There is at most one run a frame, each takes a bounded number of steps, and nothing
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

/// The last jump count a consumer of consecutive spans has read, so that a snapshot taken into
/// force between two of them, after a seek, is a jump on the first frame of the second.
///
/// # Examples
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, RunCursor, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(playing)?;
///
/// let mut cursor = RunCursor::default();
/// for run in cursor.runs(&transport, Frame::ZERO..Frame::new(512)) {
///     assert!(!run.jumped());
///     assert_eq!(run.beat_at(Frame::new(240)), Beat::new(0.01));
/// }
/// # Ok::<(), tutti_timeline::NotFinite>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunCursor {
    /// The count at the last frame of the span before.
    seen: Option<Jumps>,
}

impl RunCursor {
    /// Returns the runs of `span`, a span that follows the one given before.
    ///
    /// The first run says it [jumped](Run::jumped) when the jump count on its first frame is
    /// not the one on the last frame of the span before: a wrap there, or a snapshot taken
    /// into force since, with a seek. The first span a cursor reads says nothing jumped on its
    /// first frame. A later run of a span jumped where the loop wraps.
    ///
    /// An empty span has no run and is not remembered. The count is read by this call, not by
    /// iterating.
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
    /// Returns the [`Run`]s of `span`: the frames cut where the position stops moving evenly.
    ///
    /// A run [jumped](Run::jumped) where [`jumps_between`](Self::jumps_between) lists a jump.
    /// A consumer that reads span after span and has to see a jump made by a new snapshot
    /// keeps a [`RunCursor`].
    ///
    /// # Examples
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

    /// Returns the [`Run`]s of `span` as they will be once the
    /// [`pending_jump`](Self::pending_jump) has taken effect: what
    /// [`runs`](Self::runs) of the snapshot of that frame returns, so that a player can read
    /// ahead of a start or a seek. Nothing is cloned or allocated.
    ///
    /// `None` when nothing is pending, or what is pending has no frame yet.
    ///
    /// `span` begins on the jump's frame or after it. They are read with the tempo map and
    /// the loop of this snapshot: a change of either that is queued to apply by then gives a
    /// snapshot of its own first, or on the same frame.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    /// let seek = Command::Seek { to: Beat::new(8.0), at: At::Frame(Frame::new(500)) };
    /// let stopped = machine.command(seek, Frame::ZERO)?.unwrap();
    ///
    /// let mut runs = stopped.runs_after_jump(Frame::new(500)..Frame::new(600)).unwrap();
    /// assert_eq!(runs.next().unwrap().beat_at(Frame::new(500)), Beat::new(8.0));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn runs_after_jump(&self, span: Range<Frame>) -> Option<Runs<'_>> {
        let queued = self.queued()?;
        let frame = queued.jump.frame?;
        let beat = queued.jump.beat;
        let anchor = queued.jump.rolls.then_some(Anchor {
            since: frame,
            from: beat,
            region: self.loop_region(),
        });
        let seek = queued.moves.then_some(frame);
        Some(Runs::of(self, anchor, beat, queued.roll_frame, seek, span))
    }
}

impl<'a> Runs<'a> {
    fn new(transport: &'a Transport, span: Range<Frame>) -> Self {
        let anchor = transport.anchor();
        let stopped = transport.stopped_beat();
        let roll = transport.roll_frame();
        let seek = transport.jumped_at();
        Self::of(transport, anchor, stopped, roll, seek, span)
    }

    /// The runs of `span` for a position playing from `anchor`, or stopped on `stopped`, over
    /// the maps of `transport`.
    fn of(
        transport: &'a Transport,
        anchor: Option<Anchor>,
        stopped: Beat,
        roll: Option<Frame>,
        seek: Option<Frame>,
        span: Range<Frame>,
    ) -> Self {
        let mut view = transport.tempo_map().view(transport.rate());
        let laps = anchor.and_then(|anchor| transport.laps(&mut view, anchor));
        Self {
            transport,
            view,
            anchor,
            laps,
            stopped,
            roll,
            next: span.start.get(),
            end: span.end.get().max(span.start.get()),
            first: None,
            seek,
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
            end = end.min(since.saturating_add(laps.wrap(wraps + 1)));
        }
        let offset = (u as f64 - lap).max(0.0);
        let rate = self.transport.rate().get();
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
