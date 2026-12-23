//! A loop wraps on an exact frame, and every query follows it.

use crate::common::*;
use tutti_transport::{InvalidLoop, Jumps, LoopRegion, LoopTooShort, Transport};
use tutti_units::{Beat, Frame};

/// Loop of four beats from 0: 96 000 frames a lap.
fn four_beats() -> Transport {
    playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(0.0, 4.0)))
        .unwrap()
}

#[test]
fn a_wrap_is_on_one_frame_and_the_position_is_continuous_everywhere_else() {
    let transport = four_beats();
    let step = 1.0 / 24_000.0;
    let mut last = transport.position_at(Frame::ZERO);
    for at in 1..200_000 {
        let next = transport.position_at(frame(at));
        if at % 96_000 == 0 {
            assert_eq!(next.beat, Beat::ZERO, "frame {at}");
            assert!((last.beat.get() - (4.0 - step)).abs() < 1e-9, "frame {at}");
            assert_eq!(next.jumps.get(), last.jumps.get() + 1, "frame {at}");
        } else {
            let moved = next.beat.get() - last.beat.get();
            assert!((moved - step).abs() < 1e-9, "frame {at} moved {moved}");
            assert_eq!(next.jumps, last.jumps, "frame {at}");
        }
        last = next;
    }
    assert_eq!(last.jumps, Jumps::new(2));
}

/// At 123 BPM a beat is 960 000 / 41 frames: laps of whole frames would be 15 frames late by
/// the 41st.
#[test]
fn laps_of_a_fraction_of_a_frame_do_not_drift() {
    let transport = playing(stopped(tempo(123.0)), 0, 0.0)
        .with_loop(Some(region(0.0, 1.0)))
        .unwrap();
    // One beat is 23 414.6.. frames.
    assert_eq!(transport.position_at(frame(23_414)).jumps.get(), 0);
    let first = transport.position_at(frame(23_415));
    assert_eq!(first.jumps.get(), 1);
    assert!(first.beat.get() > 0.0 && first.beat.get() < 1.0 / 23_414.0);
    assert_eq!(transport.position_at(frame(959_999)).jumps.get(), 40);
    let whole = transport.position_at(frame(960_000));
    assert_eq!((whole.jumps.get(), whole.beat), (41, Beat::ZERO));
}

#[test]
fn playback_runs_into_a_loop_from_before_it_and_past_one_it_starts_after() {
    let looped = |from| {
        playing(stopped(tempo(120.0)), 0, from)
            .with_loop(Some(region(2.0, 6.0)))
            .unwrap()
    };
    let before = looped(1.0);
    assert_eq!(before.position_at(frame(120_000)).beat, beat(2.0));
    assert_eq!(before.position_at(frame(216_000)).beat, beat(2.0));
    assert_eq!(before.position_at(frame(216_000)).jumps.get(), 2);
    let after = looped(6.0);
    assert_eq!(after.position_at(frame(960_000)).beat, beat(46.0));
    assert_eq!(after.position_at(frame(960_000)).jumps.get(), 0);
}

#[test]
fn a_beats_frame_follows_the_wraps() {
    let transport = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(4.0, 8.0)))
        .unwrap();
    let next = |at, from| transport.next_frame_at(beat(at), frame(from));
    assert_eq!(next(5.0, 0), Some(frame(120_000)));
    assert_eq!(next(5.0, 120_001), Some(frame(216_000)));
    assert_eq!(next(5.0, 216_001), Some(frame(312_000)));
    assert_eq!(next(4.0, 96_001), Some(frame(192_000)));
    // Before the loop: once. At its end and after: never.
    assert_eq!(next(2.0, 0), Some(frame(48_000)));
    assert_eq!(next(2.0, 48_001), None);
    assert_eq!(next(8.0, 0), None);
    assert_eq!(next(f64::NAN, 0), None);
}

/// The queries against a scan of the readings, with laps of 198.6.. frames.
#[test]
fn the_next_frames_are_the_ones_a_scan_of_the_readings_finds() {
    let transport = playing(stopped(tempo(29_000.0)), 7, 0.0)
        .with_loop(Some(region(1.0, 3.0)))
        .unwrap();
    const SPAN: u64 = 1_500;
    let reading: Vec<_> = (0..SPAN + 400)
        .map(|at| transport.position_at(frame(at)))
        .collect();
    let first_from = |from: u64, reached: &dyn Fn(u64) -> bool| {
        (from.max(7)..SPAN + 400).find(|&at| reached(at)).map(frame)
    };
    let beat_of = |at: u64| reading[at as usize].beat.get();
    let wrapped = |at: u64| reading[at as usize].jumps != reading[at as usize - 1].jumps;

    for target in [1.01, 2.5, 2.995] {
        let short = |at: u64| beat_of(at) < target - 1e-9;
        // A beat in the loop's last frame, between the readings before and on a wrap, is
        // reached on the wrap.
        let reached = |at: u64| {
            if wrapped(at) {
                short(at - 1) || !short(at)
            } else {
                short(at - 1) && !short(at)
            }
        };
        for from in 0..SPAN {
            assert_eq!(
                transport.next_frame_at(beat(target), frame(from)),
                first_from(from, &reached),
                "beat {target} from {from}"
            );
        }
    }
    // The loop's start, before and after the loop is entered.
    let start =
        |at: u64| wrapped(at) || (beat_of(at) >= 1.0 - 1e-9 && beat_of(at - 1) < 1.0 - 1e-9);
    for from in 0..SPAN {
        assert_eq!(
            transport.next_frame_at(beat(1.0), frame(from)),
            first_from(from, &start),
            "the start from {from}"
        );
    }
    for grid in [0.5, 0.25] {
        let line = |at: u64| (beat_of(at) / grid + 1e-9).floor();
        let reached = |at: u64| at == 7 || wrapped(at) || line(at) > line(at - 1);
        for from in 0..SPAN {
            assert_eq!(
                transport.next_grid_frame(length(grid), frame(from)),
                first_from(from, &reached),
                "grid {grid} from {from}"
            );
        }
    }
}

#[test]
fn the_jumps_of_a_span_are_its_wraps() {
    let transport = four_beats();
    let between = |from, to| transport.jumps_between(frame(from), frame(to));
    assert_eq!(between(0, 96_000).total(), 0);
    assert_eq!(between(96_000, 96_064).frames(), [frame(96_000)]);
    assert_eq!(between(95_937, 96_001).frames(), [frame(96_000)]);
    assert_eq!(between(96_001, 96_064).total(), 0);
    assert_eq!(between(96_064, 96_000).total(), 0);
    let long = between(0, 960_000);
    assert_eq!(long.total(), 9);
    let listed = [96_000, 192_000, 288_000, 384_000].map(frame);
    assert_eq!(long.frames(), listed);
}

/// 64 frames at 120 BPM and 48 kHz are 1/375 of a beat.
#[test]
fn a_loop_shorter_than_the_largest_block_is_refused() {
    let beats = |frames: f64| frames / 24_000.0;
    let fits = region(1.0, 1.0 + beats(64.0));
    let short = region(1.0, 1.0 + beats(63.0));
    let transport = stopped(tempo(120.0));
    assert!(transport.clone().with_loop(Some(fits)).is_ok());
    assert_eq!(
        transport.with_loop(Some(short)),
        Err(LoopTooShort {
            region: short,
            max_block: BLOCK
        })
    );
    // At half the tempo the same beats are twice the frames.
    assert!(stopped(tempo(60.0)).with_loop(Some(short)).is_ok());
}

#[test]
fn a_loop_region_keeps_the_range_contract() {
    use tutti_test_support::range_contract::{RangeContract, check_range_contract};
    let pair = |start, end| (beat(start), beat(end));
    let contract = RangeContract::<LoopRegion, (Beat, Beat)> {
        valid: &[pair(0.0, 4.0), pair(-4.0, 0.0), pair(1.5, 1.75)],
        invalid: &[
            pair(4.0, 4.0),
            pair(4.0, 2.0),
            pair(0.0, f64::INFINITY),
            pair(f64::NEG_INFINITY, 0.0),
        ],
        new: |(start, end)| LoopRegion::new(start, end),
        get: Into::into,
    };
    check_range_contract(&contract);
    #[cfg(feature = "serde")]
    tutti_test_support::range_contract::check_range_serde(&contract);
    // NaN is no `Beat` equal to itself, so it is outside the contract's tables.
    assert!(LoopRegion::new(beat(f64::NAN), beat(1.0)).is_none());
    assert!(matches!(
        LoopRegion::try_from((beat(0.0), beat(f64::NAN))),
        Err(InvalidLoop(_))
    ));
}
