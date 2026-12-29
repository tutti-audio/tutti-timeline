//! Constructed transports: 48 kHz, 120 BPM in 4/4 (24 000 frames a beat) unless said.

use tutti_music::{MeterChange, MeterMap, TimeSignature};
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_timeline::{LoopRegion, Playback, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

pub(crate) const RATE: SampleRate = SampleRate::HZ_48000;
pub(crate) const BLOCK: Samples = Samples::new(64);

pub(crate) fn beat(beat: f64) -> Beat {
    Beat::new(beat)
}

pub(crate) fn length(beats: f64) -> BeatDuration {
    BeatDuration::new(beats)
}

pub(crate) fn frame(frame: u64) -> Frame {
    Frame::new(frame)
}

pub(crate) fn bpm(tempo: f64) -> Bpm {
    Bpm::new(tempo).unwrap()
}

pub(crate) fn tempo(value: f64) -> TempoMap {
    TempoMap::constant(bpm(value))
}

/// 90 BPM ramping to 171 over eight beats.
pub(crate) fn ramp() -> TempoMap {
    TempoMap::new([
        TempoPoint::ramp_time(Beat::ZERO, bpm(90.0)),
        TempoPoint::step(beat(8.0), bpm(171.0)),
    ])
    .unwrap()
}

/// `changes` as `(beat, beats in a bar, note value)`.
pub(crate) fn meter(changes: &[(f64, u32, u32)]) -> MeterMap {
    MeterMap::new(changes.iter().map(|&(at, count, value)| {
        MeterChange::new(beat(at), TimeSignature::from_numbers(count, value).unwrap())
    }))
    .unwrap()
}

pub(crate) fn region(start: f64, end: f64) -> LoopRegion {
    LoopRegion::new(beat(start), beat(end)).unwrap()
}

pub(crate) fn stopped(tempo: TempoMap) -> Transport {
    Transport::new(tempo, MeterMap::default(), RATE, BLOCK)
}

/// Playing from beat `from` on frame `since`.
pub(crate) fn playing(transport: Transport, since: u64, from: f64) -> Transport {
    transport
        .with_playback(Playback::Playing {
            since: frame(since),
            from: beat(from),
        })
        .unwrap()
}

/// A queued start or seek: where to, on which frame, and
/// whether the transport plays after it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct QueuedJump {
    pub(crate) beat: Beat,
    pub(crate) frame: Frame,
    pub(crate) rolls: bool,
}

/// The first of those queued in `transport`. A stop is none, one that moves the position included.
pub(crate) fn queued_jump(transport: &Transport) -> Option<QueuedJump> {
    let plays = |t: &Transport| matches!(t.playback(), Playback::Playing { .. });
    let mut before = transport;
    while let Some((frame, after)) = before.next_change() {
        let stops = plays(before) && !plays(after);
        let starts = !plays(before) && plays(after);
        if starts || (before.locate_id() != after.locate_id() && !stops) {
            return Some(QueuedJump {
                beat: after.position_at(frame).beat,
                frame,
                rolls: plays(after),
            });
        }
        before = after;
    }
    None
}
