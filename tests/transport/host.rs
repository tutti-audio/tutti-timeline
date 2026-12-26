//! `HostTransport`: what a host says of each block, as a transport. The figures are worked out by
//! hand at 48 kHz, where a beat at 120 BPM is 24 000 frames.

use assert_no_alloc::assert_no_alloc;
use tutti_music::TimeSignature;
use tutti_timeline::{HostPosition, HostTransport, LoopRegion, PlayState};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const BLOCK: u64 = 480;
/// The beats of a block at 120 BPM.
const STEP: f64 = 0.02;

fn host() -> HostTransport {
    HostTransport::new(SampleRate::HZ_48000, Samples::new(512))
}

fn at(beat: f64) -> HostPosition {
    HostPosition {
        playing: true,
        beat: Some(Beat::new(beat)),
        tempo: Bpm::new(120.0),
        ..HostPosition::default()
    }
}

fn beat(host: &HostTransport, frame: u64) -> f64 {
    host.transport().position_at(Frame::new(frame)).beat.get()
}

fn jumps(host: &HostTransport, frame: u64) -> u64 {
    host.transport().position_at(Frame::new(frame)).jumps.get()
}

#[track_caller]
fn assert_beat(host: &HostTransport, frame: u64, expected: f64) {
    let beat = beat(host, frame);
    assert!(
        (beat - expected).abs() < 1e-9,
        "beat {beat} on frame {frame}, not {expected}"
    );
}

/// The position moves at the tempo from the block's first frame on, and playing on is no change:
/// neither of the transport nor of its counts.
#[test]
fn a_host_that_plays_on_changes_nothing() {
    let mut host = host();
    assert!(host.update(Frame::ZERO, at(0.0)));
    assert_beat(&host, 12_000, 0.5);
    let before = host.transport().clone();
    for block in 1..1000 {
        assert!(!host.update(Frame::new(block * BLOCK), at(block as f64 * STEP)));
    }
    assert_eq!(*host.transport(), before);
    assert_eq!(host.transport().change_count(), 1);
}

/// A host counts whole frames, so what it gives is up to a frame off either way.
#[test]
fn a_position_rounded_to_a_frame_is_playing_on() {
    let mut host = host();
    host.update(Frame::ZERO, at(0.0));
    let frame = 1.0 / 24_000.0;
    for block in 1..100 {
        let off = [0.9, -0.9, 0.0][block as usize % 3] * frame;
        assert!(!host.update(Frame::new(block * BLOCK), at(block as f64 * STEP + off)));
    }
}

/// A tempo the host rounds takes it slowly away from the transport, which follows without a jump and
/// is never more than two frames out.
#[test]
fn a_host_whose_tempo_is_rounded_is_followed_without_a_jump() {
    let mut host = host();
    host.update(Frame::ZERO, at(0.0));
    // In truth 120.05 BPM: 0.2 frames a block.
    let step = STEP * 120.05 / 120.0;
    let mut changes = 0;
    for block in 1..1000 {
        let given = block as f64 * step;
        changes += u32::from(host.update(Frame::new(block * BLOCK), at(given)));
        let off = (beat(&host, block * BLOCK) - given).abs() * 24_000.0;
        assert!(off < 2.0, "{off} frames out in block {block}");
    }
    // 199.8 frames of drift, caught up more than one frame at a time.
    assert!((67..=199).contains(&changes), "{changes} changes");
    assert_eq!(jumps(&host, 1000 * BLOCK), 0);
}

/// Each block of a ramp gives a tempo and a place the old tempo does not lead to: no jump.
#[test]
fn a_tempo_ramp_is_followed_without_a_jump() {
    let mut host = host();
    // 60 to 180 BPM in 100 blocks of 4096 frames: the place is the integral of the tempo.
    let seconds = 4096.0 / 48_000.0;
    let tempo = |block: f64| 60.0 + 1.2 * block;
    for block in 0..=100 {
        let b = f64::from(block);
        let place = (60.0 * b + 0.6 * b * b) * seconds / 60.0;
        let position = HostPosition {
            tempo: Bpm::new(tempo(b)),
            ..at(place)
        };
        host.update(Frame::new(block as u64 * 4096), position);
        assert_beat(&host, block as u64 * 4096, place);
        let read = host
            .transport()
            .position_at(Frame::new(block as u64 * 4096));
        assert_eq!(read.tempo.get(), tempo(b));
    }
    assert_eq!(jumps(&host, 500_000), 0);
}

/// Two frames off is a seek, both ways, and is one jump and one locate.
#[test]
fn a_position_elsewhere_is_a_jump() {
    for to in [40.0, 0.0, STEP + 2.1 / 24_000.0, STEP - 2.1 / 24_000.0] {
        let mut host = host();
        host.update(Frame::ZERO, at(0.0));
        let locates = host.transport().locates();
        assert!(host.update(Frame::new(BLOCK), at(to)), "to {to}");
        assert_eq!(jumps(&host, BLOCK), 1, "to {to}");
        assert_ne!(host.transport().locates(), locates);
        assert_beat(&host, BLOCK, to);
    }
}

/// A start and a stop where the song stands are no jumps; a stopped host that moves is one.
#[test]
fn stopping_and_starting_in_place_is_no_jump() {
    let mut host = host();
    let stopped = |beat| HostPosition {
        playing: false,
        ..at(beat)
    };
    assert!(host.update(Frame::ZERO, at(0.0)));
    assert!(host.update(Frame::new(BLOCK), stopped(STEP)));
    let read = host.transport().position_at(Frame::new(9000));
    assert_eq!(
        (read.state, read.beat),
        (PlayState::Stopped, Beat::new(STEP))
    );
    assert!(!host.update(Frame::new(2 * BLOCK), stopped(STEP)));
    assert!(host.update(Frame::new(3 * BLOCK), at(STEP)));
    assert_beat(&host, 4 * BLOCK, 2.0 * STEP);
    assert_eq!(jumps(&host, 4 * BLOCK), 0);
    assert!(host.update(Frame::new(4 * BLOCK), stopped(2.0 * STEP)));
    assert!(host.update(Frame::new(5 * BLOCK), stopped(16.0)));
    assert_eq!(jumps(&host, 5 * BLOCK), 1);
}

/// A loop is wrapped on its frame inside a block, and the host that says so in the next block, a frame
/// before or after, does not make it two.
#[test]
fn a_loop_of_the_host_wraps_once() {
    // Beats 0 to 1 are 24 000 frames, which is in the 51st block of 480 or on its start; 500 is not.
    for (block, off) in [
        (480, 0.0),
        (500, 0.0),
        (500, 0.9),
        (500, -0.9),
        (480, 0.9),
        (480, -0.9),
        // The host is read on frame 23 999, where it has wrapped and the transport has not.
        (23_999, 1.0),
    ] {
        let mut host = host();
        let region = LoopRegion::new(Beat::ZERO, Beat::new(1.0));
        let mut frame = 0;
        while frame < 72_000 {
            let place = (frame as f64 + if frame == 0 { 0.0 } else { off }) / 24_000.0;
            let position = HostPosition {
                loop_region: region,
                ..at(place.rem_euclid(1.0))
            };
            assert_eq!(
                host.update(Frame::new(frame), position),
                frame == 0,
                "{block} {off} {frame}"
            );
            frame += block;
        }
        assert_eq!(jumps(&host, 23_999), 0);
        assert_eq!(jumps(&host, 24_000), 1);
        assert_eq!(jumps(&host, 71_999), 2);
    }
}

/// A tempo change where the two are on either side of the loop's end does not wrap again.
#[test]
fn a_tempo_change_a_frame_before_the_wrap_is_one_wrap() {
    let mut host = host();
    let region = LoopRegion::new(Beat::ZERO, Beat::new(1.0));
    let looped = |beat| HostPosition {
        loop_region: region,
        ..at(beat)
    };
    host.update(Frame::ZERO, looped(0.0));
    // The transport is on the loop's start here, and the host half a frame before its end.
    let late = HostPosition {
        tempo: Bpm::new(121.0),
        ..looped(1.0 - 0.5 / 24_000.0)
    };
    host.update(Frame::new(24_000), late);
    assert_eq!(jumps(&host, 24_000), 1);
    assert_eq!(jumps(&host, 24_100), 1);
}

/// The same the other way: the host is on the loop's start a frame before the transport is, or says its
/// end. The transport goes round with it, once and without a locate, and stays in the loop.
#[test]
fn a_tempo_change_on_a_wrap_of_the_host_stays_in_the_loop() {
    let region = LoopRegion::new(Beat::ZERO, Beat::new(1.0));
    for (said, place) in [
        (0.0, 0.0),
        (0.5 / 24_000.0, 0.5 / 24_000.0),
        (1.0, 0.0),
        (1.0 + 1e-12, 0.0),
    ] {
        let mut host = host();
        let looped = |beat| HostPosition {
            loop_region: region,
            ..at(beat)
        };
        host.update(Frame::ZERO, looped(0.0));
        let locates = host.transport().locates();
        let faster = HostPosition {
            tempo: Bpm::new(121.0),
            ..looped(said)
        };
        assert!(host.update(Frame::new(23_999), faster));
        assert_beat(&host, 23_999, place);
        assert_eq!(jumps(&host, 23_999), 1, "said {said}");
        assert_eq!(host.transport().locates(), locates, "said {said}");
        // A loop at 121 BPM is 23 801.7 frames.
        assert_eq!(jumps(&host, 23_999 + 23_700), 1);
        assert_eq!(jumps(&host, 23_999 + 23_900), 2);
    }
}

/// A seek inside a loop, or a stop that returns, of more than half its length goes to where the host says.
#[test]
fn a_seek_inside_a_loop_goes_where_the_host_says() {
    for (from, to, playing) in [(3.5, 0.5, true), (0.5, 3.5, true), (3.5, 0.0, false)] {
        let mut host = host();
        let looped = |beat, playing| HostPosition {
            playing,
            loop_region: LoopRegion::new(Beat::ZERO, Beat::new(4.0)),
            ..at(beat)
        };
        host.update(Frame::ZERO, looped(from, true));
        let before = jumps(&host, BLOCK);
        assert!(host.update(Frame::new(BLOCK), looped(to, playing)));
        assert_beat(&host, BLOCK, to);
        assert_eq!(jumps(&host, BLOCK), before + 1, "{from} to {to}");
        let next = if playing { to + STEP } else { to };
        assert!(!host.update(Frame::new(2 * BLOCK), looped(next, playing)));
    }
}

/// A host that leaves its loop at the end plays on past it, though the transport has gone round.
#[test]
fn a_loop_switched_off_at_its_end_is_played_past() {
    let mut host = host();
    let looped = HostPosition {
        loop_region: LoopRegion::new(Beat::ZERO, Beat::new(1.0)),
        ..at(0.0)
    };
    host.update(Frame::ZERO, looped);
    host.update(Frame::new(24_000), at(1.0));
    assert_beat(&host, 24_000, 1.0);
    assert_beat(&host, 48_000, 2.0);
}

/// What rounding alone moves is no change: a stopped position, and a bar line the map has on beat 0.
#[test]
fn rounding_changes_nothing() {
    let mut host = host();
    let stopped = |beat, bar| HostPosition {
        playing: false,
        bar_start: Some(Beat::new(bar)),
        ..at(beat)
    };
    host.update(Frame::ZERO, stopped(16.0, 16.0));
    for block in 1..10 {
        let off = f64::from(block % 2);
        let position = stopped(16.0 + off * 1e-12, 16.0 + off * 3e-9);
        assert!(!host.update(Frame::new(u64::from(block as u32) * BLOCK), position));
    }
}

/// A loop shorter than a block is left out; the host's own returns are the jumps.
#[test]
fn a_loop_shorter_than_a_block_is_left_out() {
    let mut host = host();
    let of = |beats| HostPosition {
        loop_region: LoopRegion::new(Beat::ZERO, Beat::new(beats)),
        ..at(0.0)
    };
    // 512 frames are 0.021 333.. beats.
    host.update(Frame::ZERO, of(0.021));
    assert_eq!(host.transport().loop_region(), None);
    host.update(Frame::ZERO, of(0.0214));
    assert!(host.transport().loop_region().is_some());
}

/// What the host leaves out stays as it was: the place moves on, the tempo and the meter stay.
#[test]
fn what_a_host_leaves_out_is_kept() {
    let mut host = host();
    let three_four = TimeSignature::from_numbers(3, 4);
    let first = HostPosition {
        signature: three_four,
        tempo: Bpm::new(60.0),
        ..at(4.0)
    };
    host.update(Frame::ZERO, first);
    let playing = HostPosition {
        playing: true,
        ..HostPosition::default()
    };
    assert!(!host.update(Frame::new(BLOCK), playing));
    let odd = HostPosition {
        beat: Some(Beat::new(f64::NAN)),
        bar_start: Some(Beat::new(f64::INFINITY)),
        ..playing
    };
    assert!(!host.update(Frame::new(2 * BLOCK), odd));
    assert_beat(&host, 48_000, 5.0);
    assert_eq!(
        Some(host.transport().meter_map().signature_at(Beat::ZERO)),
        three_four
    );
}

/// Bars start where the host says, and the same bars said again are no change.
#[test]
fn bars_start_where_the_host_says() {
    let mut host = host();
    let in_bar = |beat: f64, bar: f64, beats| HostPosition {
        signature: TimeSignature::from_numbers(beats, 4),
        bar_start: Some(Beat::new(bar)),
        ..at(beat)
    };
    // 3/4 from beat 10: lines on 1, 4, 7, 10, 13.
    host.update(Frame::ZERO, in_bar(11.0, 10.0, 3));
    let started = jumps(&host, 0);
    let bar = |host: &HostTransport, frame| {
        host.transport()
            .position_at(Frame::new(frame))
            .bar
            .bar_start
    };
    assert_eq!(bar(&host, 0), Beat::new(10.0));
    assert_eq!(bar(&host, 48_000), Beat::new(13.0));
    assert!(!host.update(Frame::new(48_000), in_bar(13.0, 13.0, 3)));
    // Beat 0 begins the short bar and is no line that whole bars are counted from.
    assert!(host.update(Frame::new(72_000), in_bar(14.0, 12.0, 3)));
    assert_eq!(bar(&host, 72_000), Beat::new(12.0));
    assert!(host.update(Frame::new(72_000), in_bar(14.0, 14.0, 4)));
    assert_eq!(bar(&host, 72_000), Beat::new(14.0));
    assert_eq!(jumps(&host, 72_000), started);
}

/// Blocks of every kind of change, each for a stretch, so that some change nothing and leave the host a
/// fraction of a frame ahead.
fn blocks() -> Vec<HostPosition> {
    let tenth_of_a_frame = 0.1 / 24_000.0;
    (0..120_u32)
        .map(|i| HostPosition {
            playing: i % 31 != 30,
            beat: (i % 5 != 4).then_some(Beat::new(
                f64::from(i) * STEP + f64::from(i % 3) * tenth_of_a_frame,
            )),
            tempo: Bpm::new(120.0 + f64::from(i / 17 % 2)),
            signature: TimeSignature::from_numbers(3 + i / 40 % 2, 4),
            bar_start: (i % 3 == 0).then_some(Beat::new(f64::from(i / 23))),
            loop_region: LoopRegion::new(Beat::ZERO, Beat::new(f64::from(i / 50 % 2) * 2.0)),
        })
        .collect()
}

/// Another one restored from a snapshot has an equal transport, and goes on as the first does.
#[test]
fn a_restored_transport_is_equal_and_goes_on_the_same() {
    let (mut first, mut second) = (host(), host());
    for (block, position) in blocks().into_iter().enumerate() {
        let frame = Frame::new(block as u64 * BLOCK);
        let mut follower = second.clone();
        assert_eq!(
            first.update(frame, position),
            follower.update(frame, position)
        );
        assert_eq!(first.transport(), follower.transport(), "block {block}");
        second.restore(&first.snapshot());
        assert_eq!(first.transport(), second.transport(), "block {block}");
        assert_eq!(first.snapshot(), second.snapshot());
    }
}

/// None of the calls of the audio thread allocates, from the first block on and of a clone too.
#[test]
fn following_a_host_does_not_allocate() {
    let blocks = blocks();
    let first = host();
    let (mut first, mut second) = (first.clone(), first);
    let mut changes = 0;
    assert_no_alloc(|| {
        for (block, position) in blocks.iter().enumerate() {
            changes += u32::from(first.update(Frame::new(block as u64 * BLOCK), *position));
            second.restore(&first.snapshot());
        }
    });
    assert!(
        (10..110).contains(&changes),
        "{changes} of the blocks change it"
    );
}
