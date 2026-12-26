//! A time map against figures computed here, along the runs of a transport.

use crate::common::*;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_timeline::{
    SecondsPerBeat, SecondsPerSecond, Segment, TimeAxis, TimeMap, TimeMapError, Transport,
};
use tutti_units::{Beat, BeatDuration, Frame, Seconds};

fn secs(value: f64) -> Seconds {
    Seconds::new(value)
}

fn per_beat(value: f64) -> SecondsPerBeat {
    SecondsPerBeat::new(value).unwrap()
}

fn per_second(value: f64) -> SecondsPerSecond {
    SecondsPerSecond::new(value).unwrap()
}

fn on_beats(start: f64, source: f64, slope: f64) -> Segment<Beat> {
    Segment {
        start: length(start),
        source: secs(source),
        slope: per_beat(slope),
    }
}

/// The source time of `map` on each frame of `from..to`, for a clip that starts on beat
/// `origin`.
fn along_beats(
    map: &TimeMap<Beat>,
    transport: &Transport,
    origin: f64,
    (from, to): (u64, u64),
) -> Vec<f64> {
    let mut hint = 0;
    let mut out = Vec::new();
    for run in transport.runs(frame(from)..frame(to)) {
        for at in run.frames().start.get()..run.frames().end.get() {
            let x = run.beat_at(Frame::new(at)) - beat(origin);
            let segment = &map.segments()[map.segment_at(x, &mut hint)];
            out.push(segment.source_at(x).get());
        }
    }
    out
}

/// A beat is half a second of source: at 120 BPM a second of it passes in 48 000 frames,
/// and at 90 BPM in two thirds as much.
#[test]
fn half_a_second_a_beat_plays_at_its_own_speed_at_120_bpm() {
    let map = TimeMap::new([on_beats(0.0, 3.0, 0.5)]).unwrap();
    for (tempo_bpm, speed) in [(120.0, 1.0), (90.0, 0.75)] {
        let transport = playing(stopped(tempo(tempo_bpm)), 0, 0.0);
        let source = along_beats(&map, &transport, 0.0, (0, 4_800));
        for (at, got) in source.iter().enumerate() {
            let expected = 3.0 + speed * at as f64 / 48_000.0;
            assert!((got - expected).abs() < 1e-12, "{tempo_bpm} frame {at}");
        }
    }
}

/// A seconds map takes the tempo map's seconds since the clip's start beat: it moves at its
/// own slope whatever the tempo.
#[test]
fn a_seconds_map_does_not_follow_the_tempo() {
    let map = TimeMap::<Seconds>::new([Segment {
        start: secs(0.0),
        source: secs(1.0),
        slope: per_second(2.0),
    }])
    .unwrap();
    let transport = playing(stopped(ramp()), 0, 0.0);
    let origin = transport.tempo_map().seconds_at(beat(1.0));
    // Beat 1 is reached where `b = r0 t + a t^2 / 2` is 1: 1.5 beats a second rising to 2.85.
    let (r0, r1) = (1.5, 2.85);
    let a = (r1 - r0) / (2.0 * 8.0 / (r0 + r1));
    let start = (f64::sqrt(r0 * r0 + 2.0 * a) - r0) / a;
    for run in transport.runs(frame(40_000)..frame(60_000)) {
        let at = run.frames().start;
        let source = map.source_at(run.seconds_at(at) - origin);
        let expected = 1.0 + 2.0 * (at.get() as f64 / 48_000.0 - start);
        assert!((source.get() - expected).abs() < 1e-9, "frame {at:?}");
    }
}

/// Tempo linear in time from 90 to 171 BPM over eight beats: `b = r0 t + a t^2 / 2`. The map
/// bends at beat 3. A source may be off by the slope over one frame of beats.
#[test]
fn a_beat_map_across_a_ramp_is_within_a_frame_of_the_tempo_integral() {
    let (r0, r1) = (1.5, 2.85);
    let a = (r1 - r0) / (2.0 * 8.0 / (r0 + r1));
    // From beat 1 the source is at 2 s and takes 0.5 s a beat, and from two beats on 0.8.
    let map = TimeMap::new([on_beats(0.0, 2.0, 0.5), on_beats(2.0, 3.0, 0.8)]).unwrap();
    let transport = playing(stopped(ramp()), 5, 0.0);
    let source = along_beats(&map, &transport, 1.0, (40_000, 110_000));
    let mut checked_both = [false; 2];
    for (index, got) in source.iter().enumerate() {
        let t = (40_000 + index as u64 - 5) as f64 / 48_000.0;
        let since_start = r0 * t + a * t * t / 2.0 - 1.0;
        let (expected, slope) = if since_start < 2.0 {
            checked_both[0] = true;
            (2.0 + 0.5 * since_start, 0.5)
        } else {
            checked_both[1] = true;
            (3.0 + 0.8 * (since_start - 2.0), 0.8)
        };
        let frame_of_beats = (r0 + a * t) / 48_000.0;
        assert!(
            (got - expected).abs() < slope * frame_of_beats,
            "frame {index}: {got}, {expected}"
        );
    }
    assert_eq!(checked_both, [true; 2], "both segments are read");
}

/// The tempo steps inside the span: the beat map follows it on the frame.
#[test]
fn a_beat_map_follows_a_tempo_step() {
    let tempo = TempoMap::new([
        TempoPoint::step(Beat::ZERO, bpm(120.0)),
        TempoPoint::step(beat(1.0), bpm(60.0)),
    ])
    .unwrap();
    let map = TimeMap::new([on_beats(0.0, 0.0, 0.5)]).unwrap();
    let transport = playing(stopped(tempo), 0, 0.0);
    let source = along_beats(&map, &transport, 0.0, (23_000, 26_000));
    for (index, got) in source.iter().enumerate() {
        let at = 23_000 + index;
        // 24 000 frames to beat 1, half a second; then 48 000 frames a beat.
        let expected = if at < 24_000 {
            at as f64 / 48_000.0
        } else {
            0.5 + 0.5 * (at - 24_000) as f64 / 48_000.0
        };
        assert!((got - expected).abs() < 1e-12, "frame {at}");
    }
}

#[test]
fn a_segment_is_in_force_from_its_start_whatever_the_hint() {
    let map = TimeMap::new((0..10).map(|k| on_beats(f64::from(k), f64::from(k), 1.0))).unwrap();
    let at = |x: f64, hint: usize| {
        let mut hint = hint;
        let index = map.segment_at(length(x), &mut hint);
        assert_eq!(hint, index);
        index
    };
    for hint in [0, 3, 4, 5, 9, 1_000] {
        assert_eq!(at(4.0, hint), 4, "hint {hint}");
        assert_eq!(at(4.999, hint), 4, "hint {hint}");
        assert_eq!(at(-2.0, hint), 0, "hint {hint}");
        assert_eq!(at(20.0, hint), 9, "hint {hint}");
    }
    // Before the first start its line goes back.
    assert_eq!(map.source_at(length(-2.0)), secs(-2.0));
    assert_eq!(map.source_at(length(12.0)), secs(12.0));
}

#[test]
fn a_jump_is_a_start_away_from_where_the_segment_before_ends() {
    // The tolerance stated beside the type: a nanosecond of source.
    let tolerance = 1e-9;
    assert_eq!(TimeMap::<Beat>::TOLERANCE, secs(tolerance));
    let jumps = |second: f64| {
        TimeMap::new([on_beats(0.0, 0.0, 0.5), on_beats(1.0, second, 0.5)])
            .unwrap()
            .jumps_at(1)
    };
    assert!(!jumps(0.5));
    assert!(!jumps(0.5 + 0.5 * tolerance));
    assert!(!jumps(0.5 - 0.5 * tolerance));
    assert!(jumps(0.5 + 2.0 * tolerance));
    assert!(jumps(0.5 - 2.0 * tolerance));
    assert!(jumps(0.0), "back to the start");
    let map = TimeMap::new([on_beats(0.0, 0.0, 0.5)]).unwrap();
    assert!(!map.jumps_at(0));
    assert!(!map.jumps_at(1));
    assert!(!map.jumps_at(usize::MAX));
}

/// Slopes computed from markers meet the next marker to rounding, which is no jump, also
/// hours into a source.
#[test]
fn markers_make_no_jumps() {
    let markers: Vec<_> = (0..500)
        .map(|k| {
            let k = f64::from(k);
            (length(k / 3.0), secs(40_000.0 + k / 7.0 + (k % 5.0) * 0.01))
        })
        .collect();
    let map = TimeMap::<Beat>::from_markers(markers.clone(), per_beat(0.5)).unwrap();
    assert_eq!(map.segments().len(), 500);
    for (index, (start, source)) in markers.into_iter().enumerate() {
        assert!(!map.jumps_at(index), "marker {index}");
        assert_eq!(map.source_at(start), source, "marker {index}");
    }
    assert_eq!(map.segments()[499].slope, per_beat(0.5));
}

fn markers<A: TimeAxis<Offset = BeatDuration>>(
    markers: &[(f64, f64)],
    after: A::Slope,
) -> Result<TimeMap<A>, TimeMapError> {
    TimeMap::from_markers(markers.iter().map(|&(x, s)| (length(x), secs(s))), after)
}

#[test]
fn what_is_no_map_is_refused_by_name() {
    let new = |segments: &[Segment<Beat>]| TimeMap::new(segments.iter().copied());
    assert_eq!(new(&[]), Err(TimeMapError::Empty));
    for bad in [f64::NAN, f64::INFINITY] {
        assert_eq!(
            new(&[on_beats(bad, 0.0, 1.0)]),
            Err(TimeMapError::NotFinite { index: 0 })
        );
        assert_eq!(
            new(&[on_beats(0.0, 0.0, 1.0), on_beats(1.0, bad, 1.0)]),
            Err(TimeMapError::NotFinite { index: 1 })
        );
    }
    assert_eq!(
        new(&[on_beats(0.0, 0.0, f64::MAX), on_beats(1e10, 0.0, 1.0)]),
        Err(TimeMapError::NotFinite { index: 1 })
    );
    for second in [1.0, 0.5] {
        assert_eq!(
            new(&[on_beats(1.0, 0.0, 1.0), on_beats(second, 1.0, 1.0)]),
            Err(TimeMapError::OutOfOrder { index: 1 })
        );
    }

    let after = per_beat(0.5);
    let from = |m: &[(f64, f64)]| markers::<Beat>(m, after);
    assert_eq!(from(&[]), Err(TimeMapError::Empty));
    assert_eq!(
        from(&[(0.0, 1.0), (1.0, 1.0)]),
        Err(TimeMapError::NotRising { index: 1 })
    );
    assert_eq!(
        from(&[(0.0, 1.0), (1.0, 0.5)]),
        Err(TimeMapError::NotRising { index: 1 })
    );
    assert_eq!(
        from(&[(1.0, 0.0), (1.0, 1.0)]),
        Err(TimeMapError::OutOfOrder { index: 1 })
    );
    assert_eq!(
        from(&[(0.0, 0.0), (f64::NAN, 1.0)]),
        Err(TimeMapError::NotFinite { index: 1 })
    );
    assert_eq!(
        from(&[(0.0, f64::INFINITY)]),
        Err(TimeMapError::NotFinite { index: 0 })
    );
}

#[test]
fn a_map_holds_4096_segments_and_no_more() {
    let segments = |count: u32| (0..count).map(|k| on_beats(f64::from(k), 0.0, 1.0));
    assert_eq!(TimeMap::<Beat>::CAPACITY, 4096);
    assert_eq!(TimeMap::new(segments(4096)).unwrap().segments().len(), 4096);
    assert_eq!(
        TimeMap::new(segments(4097)),
        Err(TimeMapError::TooManySegments)
    );
    let marked = |count: u32| {
        let points = (0..count).map(|k| (length(f64::from(k)), secs(f64::from(k))));
        TimeMap::<Beat>::from_markers(points, per_beat(1.0))
    };
    assert!(marked(4096).is_ok());
    assert_eq!(marked(4097), Err(TimeMapError::TooManySegments));
}

#[test]
fn the_slopes_keep_the_range_contract() {
    let valid = &[f64::MIN_POSITIVE, 0.5, 1.0, 4.0, f64::MAX];
    let invalid = &[0.0, -1.0, f64::INFINITY, f64::NEG_INFINITY];
    let beats = RangeContract::<SecondsPerBeat, f64> {
        valid,
        invalid,
        new: SecondsPerBeat::new,
        get: SecondsPerBeat::get,
    };
    check_range_contract(&beats);
    let seconds = RangeContract::<SecondsPerSecond, f64> {
        valid,
        invalid,
        new: SecondsPerSecond::new,
        get: SecondsPerSecond::get,
    };
    check_range_contract(&seconds);
    #[cfg(feature = "serde")]
    {
        tutti_test_support::range_contract::check_range_serde(&beats);
        tutti_test_support::range_contract::check_range_serde(&seconds);
    }
    assert!(SecondsPerBeat::new(f64::NAN).is_none());
    assert!(SecondsPerSecond::new(f64::NAN).is_none());
}
