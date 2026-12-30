use crate::loop_region::LoopRegion;
use crate::transport::{Counts, Playback, Transport};
use bytemuck::{Pod, Zeroable};
use tutti_music::{MeterMap, TimeSignature};
use tutti_tempo::{FRAME_TOLERANCE, TempoMap};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

/// The beats that rounding alone puts between two readings of one position: far below a frame at
/// any tempo, and twice the step of the coarsest position a plugin format has (2^-31 of a beat).
const ROUNDING: f64 = 1e-9;

/// What a host, such as a DAW running your plugin, says about its transport at the start of a
/// block.
///
/// A `beat`, `tempo` or `signature` left as `None` is one the host does not give.
/// [`HostTransport::update`] keeps the last value, and a missing position moves on at the tempo.
///
/// # Examples
///
/// ```
/// use tutti_timeline::HostPosition;
/// use tutti_units::{Beat, Bpm};
///
/// let position = HostPosition {
///     playing: true,
///     beat: Some(Beat::new(16.0)),
///     tempo: Bpm::new(96.0),
///     ..HostPosition::default()
/// };
/// # let _ = position;
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostPosition {
    /// Whether the song is playing.
    pub playing: bool,
    /// The position, in beats, on the block's first frame.
    pub beat: Option<Beat>,
    /// The tempo there.
    pub tempo: Option<Bpm>,
    /// The time signature there.
    pub signature: Option<TimeSignature>,
    /// The beat on which the current bar starts.
    ///
    /// With `None` the bar lines stay where they are, and those of a new signature are counted from
    /// beat 0.
    pub bar_start: Option<Beat>,
    /// The loop, or `None` when the host is not looping.
    pub loop_region: Option<LoopRegion>,
}

/// A [`Transport`] that follows a plugin host, which says where it is at the start of each block.
///
/// A [`Machine`](crate::Machine) decides what its transport does. A plugin cannot: its host calls
/// it with the position and tempo of each block, on the audio thread. Call
/// [`update`](Self::update) with them before rendering the block, then read the
/// [`transport`](Self::transport).
///
/// # Examples
///
/// A host plays on, then jumps back:
///
/// ```
/// use tutti_timeline::{HostPosition, HostTransport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let mut host = HostTransport::new(SampleRate::HZ_48000, Samples::new(512));
/// let mut position = HostPosition {
///     playing: true,
///     beat: Some(Beat::new(8.0)),
///     tempo: Bpm::new(120.0),
///     ..HostPosition::default()
/// };
/// assert!(host.update(Frame::ZERO, position));
///
/// // 24 000 frames are a beat, so 480 frames later the host is at beat 8.02: it played on.
/// position.beat = Some(Beat::new(8.02));
/// assert!(!host.update(Frame::new(480), position));
///
/// // It went back to beat 4.
/// position.beat = Some(Beat::new(4.0));
/// let before = host.transport().position_at(Frame::new(959)).jumps;
/// assert!(host.update(Frame::new(960), position));
/// let there = host.transport().position_at(Frame::new(960));
/// assert_eq!(there.beat, Beat::new(4.0));
/// assert_ne!(there.jumps, before);
/// ```
///
/// # What counts as a jump
///
/// The position a block starts on is compared with where the last block's tempo would take it. A
/// host that simply plays on changes nothing, and the transport stays exactly the same.
///
/// During a tempo ramp the position lies between where the old and new tempo would take it, which
/// is also playing on. A position more than a frame outside that is a seek. It counts in
/// [`Position::jumps`](crate::Position::jumps) and [`Transport::locate_id`].
///
/// A looping host goes back to the start by itself, and the transport wraps there too, on the
/// frame it works out. The two may be a frame apart, and count as one jump.
///
/// # What a host does not say
///
/// The tempo and signature are those of the current block, used for the whole song: a change to
/// come is unknown until the host says it.
///
/// Bars are numbered from beat 0 in the current signature, which differs from the host's numbers
/// once the signature has changed in the song. If no bar line falls on beat 0, a bar starts there
/// anyway and lasts to the first line.
///
/// A loop shorter than the largest block is ignored, and each return of the host to its start is
/// a jump.
///
/// # Real time
///
/// [`update`](Self::update), [`snapshot`](Self::snapshot) and [`restore`](Self::restore) do not
/// allocate or free, so they are safe on the audio thread. That stops being true while you keep a
/// clone of the [`transport`](Self::transport), which shares its maps. Creating or cloning a
/// `HostTransport` allocates, and a clone shares nothing with the original.
#[derive(Debug)]
pub struct HostTransport {
    transport: Transport,
    /// The frame of the last update.
    updated_at: Frame,
    /// How far the host was ahead of the transport there, under a frame.
    ahead: BeatDuration,
}

impl HostTransport {
    /// Creates a transport stopped on beat 0, at 120 BPM and in 4/4 until the host says otherwise.
    ///
    /// `rate` is the sample rate. `max_block` is the most frames rendered at once, which is also
    /// the shortest a loop may be.
    ///
    /// # Examples
    ///
    /// Before the host has said anything:
    ///
    /// ```
    /// use tutti_timeline::{HostTransport, PlayState};
    /// use tutti_units::{Frame, SampleRate, Samples};
    ///
    /// let host = HostTransport::new(SampleRate::HZ_48000, Samples::new(512));
    /// let position = host.transport().position_at(Frame::ZERO);
    /// assert_eq!(position.state, PlayState::Stopped);
    /// assert_eq!(position.tempo.get(), 120.0);
    /// ```
    #[must_use]
    pub fn new(rate: SampleRate, max_block: Samples) -> Self {
        let tempo = TempoMap::constant(const { Bpm::new(120.0).unwrap() });
        let transport = Transport::new(tempo, roomy_meter(), rate, max_block);
        Self {
            transport,
            updated_at: Frame::ZERO,
            ahead: BeatDuration::ZERO,
        }
    }

    /// Returns the transport as of the last [`update`](Self::update), which answers for every frame
    /// from that block on.
    #[must_use]
    pub const fn transport(&self) -> &Transport {
        &self.transport
    }

    /// Takes what the host says about the block that starts on `frame`.
    ///
    /// Returns `true` if that changed the transport. `frame` is your engine's frame count and must
    /// not go backwards. A `beat` or `bar_start` that is NaN or infinite counts as missing.
    ///
    /// See [`HostTransport`](Self#examples) for an example.
    pub fn update(&mut self, frame: Frame, host: HostPosition) -> bool {
        let bar_start = host.bar_start.filter(|beat| beat.get().is_finite());
        let moved = self.follow(frame, &host);
        let meter = self.set_meter(host.signature, bar_start);
        if moved || meter {
            self.transport.count_change(frame);
        }
        // A zeroed snapshot that was restored left no number: what the host says makes one.
        if moved || meter || self.transport.revision().is_none() {
            self.transport.take_new_revision();
        }
        self.updated_at = frame;
        moved || meter
    }

    /// Takes the position, the tempo and the loop, and says whether they changed the transport.
    fn follow(&mut self, frame: Frame, host: &HostPosition) -> bool {
        let rate = self.transport.sample_rate();
        let was_playing = matches!(self.transport.playback(), Playback::Playing { .. });
        let region = self.transport.loop_region();
        let old_tempo = self.tempo();
        let tempo = host.tempo.unwrap_or(old_tempo);
        let beats = |tempo: Bpm, frames: f64| {
            tempo
                .to_frames_per_beat(rate)
                .map_or(BeatDuration::ZERO, |per_beat| per_beat.to_beats(frames))
        };

        let shortest = self.transport.max_block().get().max(1) as f64 - FRAME_TOLERANCE;
        let new_region = host
            .loop_region
            .filter(|region| region.length() >= beats(tempo, shortest));

        let expected = self.transport.position_at(frame).beat;
        let beat = host
            .beat
            .filter(|beat| beat.get().is_finite())
            .unwrap_or(expected);
        let rounding = BeatDuration::new(ROUNDING);
        let one_frame = beats(tempo, 1.0).max(beats(old_tempo, 1.0)) + rounding;
        let plays_on = |ahead: BeatDuration| {
            if was_playing && host.playing {
                // Along a ramp the position is between where the two tempos take it.
                let block = frame.get().saturating_sub(self.updated_at.get()) as f64;
                let ramp = beats(tempo, block) - beats(old_tempo, block);
                let since = ahead - self.ahead;
                ahead.abs() <= one_frame
                    || since >= ramp.min(BeatDuration::ZERO) - one_frame
                        && since <= ramp.max(BeatDuration::ZERO) + one_frame
            } else if was_playing || host.playing {
                ahead.abs() <= one_frame
            } else {
                ahead.abs() <= rounding
            }
        };

        // Where one of the two has gone round the loop and the other is about to, they are apart
        // by the short way.
        let short_way = region
            .filter(|_| was_playing && host.playing && new_region == region)
            .filter(|region| {
                let within = region.start() - one_frame..=region.end() + one_frame;
                within.contains(&beat) && within.contains(&expected)
            })
            .map(|region| {
                let ahead = beat - expected;
                ahead - region.length() * libm::round(ahead / region.length())
            })
            .filter(|ahead| plays_on(*ahead));
        let ahead = short_way.unwrap_or(beat - expected);
        let continues = plays_on(ahead);
        let same = was_playing == host.playing && tempo == old_tempo && new_region == region;
        // A host that rounds its tempo moves away from the transport little by little.
        let drifted = ahead.abs() > one_frame;
        if same && continues && !drifted {
            self.ahead = ahead;
            return false;
        }

        // The host has gone round first: the transport goes with it, since one put at the end of a
        // loop plays on past it.
        let wraps = region.filter(|region| {
            short_way.is_some()
                && expected < region.end()
                && expected + ahead >= region.end() - rounding
        });
        let beat = match wraps {
            Some(region) => (expected + ahead - region.length()).max(region.start()),
            // The transport has gone round first, and does not again.
            None if short_way.is_some() => expected + ahead,
            None => beat,
        };
        let playback = if host.playing {
            Playback::Playing {
                since: frame,
                from: beat,
            }
        } else {
            Playback::Stopped { beat }
        };
        // Before the loop and the tempo change: the wraps up to here are counted under the old ones.
        self.transport.change(frame, playback, !continues);
        if wraps.is_some() {
            self.transport.count_wrap(frame);
        }
        self.transport.set_loop(new_region);
        if tempo != old_tempo {
            self.transport.tempo_mut().set_constant(tempo);
        }
        self.ahead = BeatDuration::ZERO;
        true
    }

    /// Takes the signature and the bar lines, and says whether they changed.
    fn set_meter(&mut self, signature: Option<TimeSignature>, bar_start: Option<Beat>) -> bool {
        let (old, first_line) = self.meter();
        let signature = signature.unwrap_or(old);
        let bar_line = match bar_start {
            Some(bar_start) => {
                let length = signature.bar_length();
                let bars = (bar_start - first_line) / length;
                let off = length * (bars - libm::round(bars));
                // No less than what the map takes for a whole bar, 1e-9 of one: a line it moved onto
                // beat 0 is the same line in the next block.
                let rounding = length.max(BeatDuration::new(1.0)) * (2.0 * ROUNDING);
                if signature == old && off.abs() <= rounding {
                    return false;
                }
                bar_start
            }
            None if signature == old => return false,
            None => Beat::ZERO,
        };
        // `bar_line` is finite, which is all that is asked of it.
        let set = self
            .transport
            .meter_mut()
            .set_signature(signature, bar_line);
        set.is_ok()
    }

    /// The tempo, which is one for the whole song.
    fn tempo(&self) -> Bpm {
        self.transport.tempo_map().points()[0].tempo
    }

    /// The signature, and the first bar line that whole bars are counted from.
    fn meter(&self) -> (TimeSignature, Beat) {
        let changes = self.transport.meter_map().changes();
        let last = changes[changes.len() - 1];
        (last.signature, last.beat)
    }

    /// Returns the state as plain data, for another `HostTransport` to [`restore`](Self::restore).
    #[must_use]
    pub fn snapshot(&self) -> HostSnapshot {
        let (signature, first_line) = self.meter();
        let (playing, beat, since) = match self.transport.playback() {
            Playback::Stopped { beat } => (0, beat, Frame::ZERO),
            Playback::Playing { since, from } => (HostSnapshot::PLAYING, from, since),
        };
        let region = self.transport.loop_region();
        HostSnapshot {
            flags: playing | region.map_or(0, |_| HostSnapshot::LOOPS),
            beat: beat.get(),
            since: since.get(),
            tempo: self.tempo().get(),
            beats_per_bar: signature.beats_per_bar().get().into(),
            note_value: signature.note_value().get().into(),
            first_line: first_line.get(),
            loop_start: region.map_or(0.0, |region| region.start().get()),
            loop_end: region.map_or(0.0, |region| region.end().get()),
            counts: self.transport.counts(),
            revision: self
                .transport
                .revision()
                .map_or(0, |revision| revision.get()),
            updated_at: self.updated_at.get(),
            ahead: self.ahead.get(),
        }
    }

    /// Takes over the state that `snapshot` was made from.
    ///
    /// If both were created with the same sample rate and largest block, their transports are then
    /// equal. This way each reader of one host has a transport of its own, which nothing else
    /// changes while it reads.
    ///
    /// # Examples
    ///
    /// Hand the state to a second reader:
    ///
    /// ```
    /// use tutti_timeline::{HostPosition, HostTransport};
    /// use tutti_units::{Bpm, Frame, SampleRate, Samples};
    ///
    /// let new = || HostTransport::new(SampleRate::HZ_48000, Samples::new(512));
    /// let (mut host, mut reader) = (new(), new());
    /// let position = HostPosition { playing: true, tempo: Bpm::new(96.0), ..HostPosition::default() };
    /// host.update(Frame::ZERO, position);
    ///
    /// reader.restore(&host.snapshot());
    /// assert_eq!(reader.transport(), host.transport());
    /// ```
    pub fn restore(&mut self, snapshot: &HostSnapshot) {
        // A snapshot holds what `snapshot` wrote, so none of the values is out of its range.
        if let Some(tempo) = Bpm::new(snapshot.tempo).filter(|tempo| *tempo != self.tempo()) {
            self.transport.tempo_mut().set_constant(tempo);
        }
        let first_line = Beat::new(snapshot.first_line);
        if let (Ok(beats_per_bar), Ok(note_value)) = (
            u32::try_from(snapshot.beats_per_bar),
            u32::try_from(snapshot.note_value),
        ) && let Some(signature) = TimeSignature::from_numbers(beats_per_bar, note_value)
            && (signature, first_line) != self.meter()
        {
            let _ = self
                .transport
                .meter_mut()
                .set_signature(signature, first_line);
        }
        let region = LoopRegion::new(Beat::new(snapshot.loop_start), Beat::new(snapshot.loop_end));
        self.transport
            .set_loop(region.filter(|_| snapshot.flags & HostSnapshot::LOOPS != 0));
        let beat = Beat::new(snapshot.beat);
        let playback = if snapshot.flags & HostSnapshot::PLAYING != 0 {
            Playback::Playing {
                since: Frame::new(snapshot.since),
                from: beat,
            }
        } else {
            Playback::Stopped { beat }
        };
        self.transport
            .restore(playback, snapshot.counts, snapshot.revision);
        self.updated_at = Frame::new(snapshot.updated_at);
        self.ahead = BeatDuration::new(snapshot.ahead);
    }
}

impl Clone for HostTransport {
    /// Returns another one in the same state, with maps of its own.
    fn clone(&self) -> Self {
        let mut clone = Self::new(self.transport.sample_rate(), self.transport.max_block());
        clone.restore(&self.snapshot());
        clone
    }
}

/// The state of a [`HostTransport`] as plain data of a fixed size.
///
/// It goes through anything that carries [`Pod`] (plain old data) values, such as a sequence
/// lock: from the thread that [updates](HostTransport::update) a transport to one of the same
/// program that [restores](HostTransport::restore) it. Only the same revision of this crate can
/// read it, so do not save it to a file. Do not pass it to another process either: it carries the
/// song's [`Revision`](crate::Revision), which only the program that made it keeps apart from
/// others.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct HostSnapshot {
    flags: u64,
    beat: f64,
    since: u64,
    tempo: f64,
    beats_per_bar: u64,
    note_value: u64,
    first_line: f64,
    loop_start: f64,
    loop_end: f64,
    counts: Counts,
    revision: u64,
    updated_at: u64,
    ahead: f64,
}

impl HostSnapshot {
    const PLAYING: u64 = 1;
    const LOOPS: u64 = 1 << 1;
}

/// A 4/4 map with the room for any signature and bar line, so that setting one does not allocate.
fn roomy_meter() -> MeterMap {
    let mut meter = MeterMap::default();
    // The line is finite.
    let _ = meter.set_signature(TimeSignature::default(), Beat::ZERO);
    meter
}
