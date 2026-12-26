//! Grid lines: multiples from the meter change in force, stopped or playing.

use crate::common::*;
use tutti_timeline::{GridPosition, Playback, Transport};
use tutti_units::Frame;

/// 4/4 for two bars, then 3/4 from beat 8 (frame 192 000).
fn four_then_three() -> Transport {
    Transport::new(
        tempo(120.0),
        meter(&[(0.0, 4, 4), (8.0, 3, 4)]),
        RATE,
        BLOCK,
    )
}

fn next(transport: &Transport, grid: f64, from: u64) -> Option<Frame> {
    transport.next_grid_frame(length(grid), frame(from))
}

#[test]
fn bars_are_followed_through_a_change_of_meter() {
    let transport = playing(four_then_three(), 0, 0.0);
    assert_eq!(next(&transport, 4.0, 0), Some(Frame::ZERO));
    assert_eq!(next(&transport, 4.0, 1), Some(frame(96_000)));
    assert_eq!(next(&transport, 4.0, 96_001), Some(frame(192_000)));
    assert_eq!(next(&transport, 3.0, 192_001), Some(frame(264_000)));
    assert_eq!(next(&transport, 3.0, 264_001), Some(frame(336_000)));
    assert_eq!(transport.position_at(frame(192_000)).bar.bar.get(), 3);
    assert_eq!(transport.position_at(frame(264_000)).bar.bar.get(), 4);
}

/// A change in the middle of a bar ends it: the change is a line, and the grid restarts.
#[test]
fn a_change_of_meter_is_a_line() {
    let transport = Transport::new(
        tempo(120.0),
        meter(&[(0.0, 4, 4), (6.0, 7, 8)]),
        RATE,
        BLOCK,
    );
    let transport = playing(transport, 0, 0.0);
    assert_eq!(next(&transport, 4.0, 96_001), Some(frame(144_000)));
    // A bar of 7/8 is 3.5 quarter notes.
    assert_eq!(next(&transport, 3.5, 144_001), Some(frame(228_000)));
}

/// Stopped, the grid is the song laid on the engine's clock from frame 0, wherever the
/// position stays and whatever loop is set.
#[test]
fn a_stopped_transport_counts_its_grid_on_the_engines_clock() {
    let transport = four_then_three().with_loop(Some(region(1.0, 2.0))).unwrap();
    assert_eq!(next(&transport, 4.0, 1_000), Some(frame(96_000)));
    assert_eq!(next(&transport, 4.0, 96_000), Some(frame(96_000)));
    assert_eq!(next(&transport, 0.25, 6_001), Some(frame(12_000)));
}

#[test]
fn a_grid_that_is_no_length_has_no_line() {
    let transport = playing(four_then_three(), 0, 0.0);
    for grid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(next(&transport, grid, 0), None, "{grid}");
    }
}

/// A loop from 0.5 to 1.5 holds beat 1 alone of the lines of a whole beat.
#[test]
fn a_loop_without_a_line_has_none_once_it_is_entered() {
    let transport = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(1.25, 1.75)))
        .unwrap();
    assert_eq!(next(&transport, 1.0, 1), Some(frame(24_000)));
    assert_eq!(next(&transport, 1.0, 24_001), None);
}

fn read(transport: &Transport, grid: f64, at: u64) -> GridPosition {
    transport.grid_position_at(length(grid), frame(at)).unwrap()
}

/// A ramp under changes of signature off the grids used, two of them within one bar.
fn changing() -> Transport {
    let meter = meter(&[(0.0, 4, 4), (6.0, 7, 8), (7.0, 3, 4)]);
    Transport::new(ramp(), meter, RATE, BLOCK)
}

/// Each frame of `0..span` against `next_grid_frame`: a line's frame reads a fraction of 0 and
/// the next index, any other the same index and a greater fraction.
fn every_line_counts(transport: &Transport, grid: f64, span: u64) {
    let mut line = next(transport, grid, 0).unwrap();
    let mut last = read(transport, grid, 0);
    assert_eq!((line, last.index, last.fraction), (Frame::ZERO, 0, 0.0));
    let mut lines = 0;
    for at in 1..span {
        if line.get() < at {
            line = next(transport, grid, at).unwrap();
        }
        let now = read(transport, grid, at);
        if line.get() == at {
            assert_eq!(
                (now.index, now.fraction),
                (last.index + 1, 0.0),
                "grid {grid}: the line on {at}"
            );
            lines += 1;
        } else {
            assert_eq!(now.index, last.index, "grid {grid}: frame {at}");
            assert!(
                now.fraction > last.fraction && now.fraction < 1.0,
                "grid {grid}: frame {at} reads {} after {}",
                now.fraction,
                last.fraction
            );
        }
        last = now;
    }
    assert!(lines > 3, "grid {grid} crossed {lines} lines");
}

#[test]
fn a_grid_position_is_zero_and_counts_up_on_each_line_and_rises_between() {
    for transport in [playing(changing(), 0, 0.0), changing()] {
        for grid in [4.0, 0.75] {
            every_line_counts(&transport, grid, 300_000);
        }
    }
}

/// Tempo linear in time from 90 to 171 BPM over eight beats: `D` seconds at a mean of 130.5,
/// and `(90 t + 81 t² / 2D) / 60` beats by the second `t`.
#[test]
fn a_fraction_follows_a_tempo_ramp() {
    let transport = playing(
        Transport::new(ramp(), meter(&[(0.0, 4, 4)]), RATE, BLOCK),
        0,
        0.0,
    );
    let duration = 8.0 * 60.0 / 130.5;
    for at in [1_000, 20_000, 77_777, 150_000] {
        let t = at as f64 / 48_000.0;
        let beats = (90.0 * t + 81.0 * t * t / (2.0 * duration)) / 60.0;
        let reading = read(&transport, 0.75, at);
        assert_eq!(reading.index, (beats / 0.75) as i64, "frame {at}");
        assert!(
            (reading.fraction - (beats / 0.75).fract()).abs() < 1e-9,
            "frame {at} reads {}",
            reading.fraction
        );
    }
}

/// Lines of 4 beats under changes at 6 and 7: on beats 0, 4, 6, 7 and 11.
#[test]
fn a_grid_position_restarts_at_a_change_of_meter_and_counts_through_it() {
    let meter = meter(&[(0.0, 4, 4), (6.0, 7, 8), (7.0, 3, 4)]);
    let transport = playing(Transport::new(tempo(120.0), meter, RATE, BLOCK), 0, 0.0);
    for (beats, index, fraction) in [
        (5.0, 1, 0.25),
        (5.5, 1, 0.375),
        (6.0, 2, 0.0),
        (6.5, 2, 0.125),
        (7.0, 3, 0.0),
        (10.0, 3, 0.75),
        (11.0, 4, 0.0),
    ] {
        let at = (beats * 24_000.0) as u64;
        let reading = read(&transport, 4.0, at);
        assert_eq!(
            (reading.index, reading.fraction),
            (index, fraction),
            "beat {beats}"
        );
    }
}

#[test]
fn a_loop_wrap_takes_a_grid_position_back_to_the_place_it_lands_on() {
    let looped = |start, end| {
        playing(stopped(tempo(120.0)), 0, 0.0)
            .with_loop(Some(region(start, end)))
            .unwrap()
    };
    let reading = |transport: &Transport, at| {
        let r = read(transport, 1.0, at);
        (r.index, r.fraction)
    };
    // The loop starts on a line: the wrap, on frame 96 000, is it.
    let whole = looped(0.0, 4.0);
    assert_eq!(reading(&whole, 84_000), (3, 0.5));
    assert_eq!(reading(&whole, 96_000), (0, 0.0));
    assert_eq!(reading(&whole, 108_000), (0, 0.5));
    // It starts between two: the wrap, on frame 84 000, is none.
    let between = looped(1.5, 3.5);
    assert_eq!(next(&between, 1.0, 72_001), Some(frame(96_000)));
    assert_eq!(reading(&between, 72_000), (3, 0.0));
    assert_eq!(reading(&between, 84_000), (1, 0.5));
    assert_eq!(reading(&between, 96_000), (2, 0.0));
}

/// Beat 2 falls 0.4 of a frame after frame 48 000 and the loop ends 0.3 of a frame after it, so
/// the line is read on the wrap, frame 48 001, though the position there is back at beat 0.5.
#[test]
fn a_line_in_the_last_frame_of_a_lap_is_read_on_the_wrap() {
    let frames = |n: f64| n / 24_000.0;
    let transport = playing(stopped(tempo(120.0)), 0, -frames(0.4))
        .with_loop(Some(region(0.5, 2.0 + frames(0.3))))
        .unwrap();
    assert_eq!(next(&transport, 1.0, 48_000), Some(frame(48_001)));
    let on = read(&transport, 1.0, 48_001);
    assert_eq!((on.index, on.fraction), (2, 0.0));
    let after = read(&transport, 1.0, 48_002);
    assert_eq!(after.index, 0);
    assert!((after.fraction - 0.5).abs() < 1e-3, "{}", after.fraction);
}

/// Stopped, the reading is of the grid on the engine's clock, whatever beat the position stays
/// on and whatever loop is set. Playing, a frame before `since` reads as `since`.
#[test]
fn a_grid_position_uses_the_grid_next_grid_frame_does() {
    let still = four_then_three().with_loop(Some(region(1.0, 2.0))).unwrap();
    let reading = read(&still, 1.0, 108_000);
    assert_eq!((reading.index, reading.fraction), (4, 0.5));
    let late = playing(four_then_three(), 48_000, 1.5);
    assert_eq!(read(&late, 1.0, 0), read(&late, 1.0, 48_000));
    assert_eq!(read(&late, 1.0, 0).fraction, 0.5);
}

#[test]
fn a_grid_that_is_no_length_has_no_position() {
    let transport = playing(four_then_three(), 0, 0.0);
    for grid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            transport.grid_position_at(length(grid), Frame::ZERO),
            None,
            "{grid}"
        );
    }
}

fn of(transport: &Transport, grid: f64, at: f64) -> Option<(i64, f64)> {
    transport
        .grid_position_of(length(grid), beat(at))
        .map(|p| (p.index, p.fraction))
}

/// Lines of 4 beats under changes at 6 and 7: on beats 0, 4, 6, 7 and 11, and every 4 before 0.
/// The playback and the loop do not move a beat's reading.
#[test]
fn a_beats_grid_position_is_counted_from_the_meter_alone() {
    let meter = meter(&[(0.0, 4, 4), (6.0, 7, 8), (7.0, 3, 4)]);
    let still = Transport::new(ramp(), meter, RATE, BLOCK);
    let looped = playing(still.clone(), 0, 2.0)
        .with_loop(Some(region(1.0, 5.0)))
        .unwrap();
    for transport in [still, looped] {
        for (at, index, fraction) in [
            (-5.0, -2, 0.75),
            (-4.0, -1, 0.0),
            (-1.0, -1, 0.75),
            (0.0, 0, 0.0),
            (5.0, 1, 0.25),
            (6.0, 2, 0.0),
            (7.0, 3, 0.0),
            (10.0, 3, 0.75),
            (13.0, 4, 0.5),
            // A rounding step either side of a line is on it.
            (4.0 - 1e-12, 1, 0.0),
            (4.0 + 1e-12, 1, 0.0),
        ] {
            assert_eq!(
                of(&transport, 4.0, at),
                Some((index, fraction)),
                "beat {at}"
            );
        }
    }
}

/// Every frame of a looped, ramping playback: the reading is that of the beat there, bit for
/// bit, except on a line's frame, which reads 0.
#[test]
fn a_playing_frame_reads_as_its_beat_does_off_the_lines() {
    let transport = playing(changing(), 100, 0.3)
        .with_loop(Some(region(1.5, 7.5)))
        .unwrap();
    let grid = length(0.75);
    let mut line = transport.next_grid_frame(grid, Frame::ZERO).unwrap();
    let mut past_a_line = 0;
    for at in 0..300_000 {
        if line.get() < at {
            line = transport.next_grid_frame(grid, frame(at)).unwrap();
        }
        let there = transport.position_at(frame(at)).beat;
        let of_beat = transport.grid_position_of(grid, there).unwrap();
        let at_frame = transport.grid_position_at(grid, frame(at)).unwrap();
        if line.get() == at {
            assert_eq!(at_frame.fraction, 0.0, "frame {at}");
            past_a_line += usize::from(of_beat.fraction > 0.0);
        } else {
            assert_eq!(at_frame, of_beat, "frame {at}");
        }
    }
    assert!(past_a_line > 3, "{past_a_line} line frames are past theirs");
}

/// Stopped, the position stays on its beat while the frame's reading is the engine clock's.
#[test]
fn a_stopped_beat_keeps_its_reading() {
    let transport = four_then_three()
        .with_playback(Playback::Stopped { beat: beat(9.5) })
        .unwrap();
    for at in [0, 108_000, 500_000] {
        let there = transport.position_at(frame(at)).beat;
        assert_eq!(of(&transport, 1.0, there.get()), Some((9, 0.5)), "{at}");
    }
    assert_eq!(read(&transport, 1.0, 108_000).index, 4);
}

#[test]
fn no_length_or_no_beat_has_no_position() {
    let transport = four_then_three();
    for grid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(of(&transport, grid, 1.0), None, "grid {grid}");
    }
    for at in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(of(&transport, 1.0, at), None, "beat {at}");
    }
}
