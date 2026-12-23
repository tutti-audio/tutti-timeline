//! Grid lines: multiples from the meter change in force, stopped or playing.

use crate::common::*;
use tutti_transport::Transport;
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
