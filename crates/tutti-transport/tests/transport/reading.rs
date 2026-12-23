//! One reading for a frame: the position follows the tempo map from where playback counts.

use crate::common::*;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_transport::{NotFinite, PlayState, Playback};
use tutti_units::{Beat, Frame};

#[test]
fn a_stopped_transport_reads_the_same_at_every_frame() {
    let transport = stopped(tempo(120.0))
        .with_playback(Playback::Stopped { beat: beat(5.5) })
        .unwrap();
    for at in [0, 1, 96_000, u64::from(u32::MAX)] {
        let position = transport.position_at(frame(at));
        assert_eq!(position.beat, beat(5.5));
        assert_eq!(position.state, PlayState::Stopped);
        assert_eq!(position.bar.bar.get(), 2);
        assert_eq!(position.jumps.get(), 0);
    }
    assert_eq!(transport.next_frame_at(beat(5.5), Frame::ZERO), None);
}

#[test]
fn playing_advances_a_beat_in_24_000_frames_from_where_it_counts() {
    let transport = playing(stopped(tempo(120.0)), 1_000, 2.0);
    assert_eq!(transport.position_at(frame(1_000)).beat, beat(2.0));
    assert_eq!(transport.position_at(frame(25_000)).beat, beat(3.0));
    // A frame before the one it counts from reads as that one.
    assert_eq!(transport.position_at(Frame::ZERO).beat, beat(2.0));
    assert_eq!(
        transport.position_at(frame(49_000)).state,
        PlayState::Playing
    );
    let per_beat = transport.frames_per_beat_at(frame(49_000)).unwrap();
    assert_eq!(per_beat.get(), 24_000.0);
}

#[test]
fn a_recording_playback_reads_as_recording() {
    let transport = stopped(tempo(120.0))
        .with_playback(Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
            recording: true,
        })
        .unwrap();
    assert_eq!(transport.position_at(frame(1)).state, PlayState::Recording);
}

#[test]
fn a_beat_that_is_not_finite_is_refused() {
    for figure in [f64::NAN, f64::INFINITY] {
        let playback = Playback::Stopped { beat: beat(figure) };
        let refused = stopped(tempo(120.0)).with_playback(playback);
        assert!(matches!(refused, Err(NotFinite(b)) if !b.get().is_finite()));
    }
}

/// On the frame of a tempo step the tempo, and the frames in a beat, are the new ones.
#[test]
fn a_tempo_step_takes_effect_on_its_frame() {
    let map = TempoMap::new([
        TempoPoint::step(Beat::ZERO, bpm(120.0)),
        TempoPoint::step(beat(4.0), bpm(60.0)),
    ])
    .unwrap();
    let transport = playing(stopped(map), 0, 0.0);
    assert_eq!(transport.position_at(frame(95_999)).tempo, bpm(120.0));
    assert_eq!(transport.position_at(frame(96_000)).tempo, bpm(60.0));
    assert_eq!(transport.position_at(frame(144_000)).beat, beat(5.0));
}

#[test]
fn without_a_loop_a_beat_is_on_the_tempo_maps_frame_after_the_start() {
    let map = ramp();
    let transport = playing(stopped(map.clone()), 1_000, 0.0);
    let mut view = map.view(RATE);
    for step in 0..400 {
        let at = beat(f64::from(step) * 0.031_25);
        let expected = frame(1_000 + view.frame_at_or_after(at).get());
        assert_eq!(transport.next_frame_at(at, Frame::ZERO), Some(expected));
        assert_eq!(transport.next_frame_at(at, expected), Some(expected));
        assert_eq!(transport.next_frame_at(at, frame(expected.get() + 1)), None);
    }
}
