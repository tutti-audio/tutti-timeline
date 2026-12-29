//! Frames so far out that an `f64` does not tell them apart: every answer is still in the span
//! that was asked for, so that what goes through a song step by step comes to an end.

use crate::common::{playing, region, stopped, tempo};
use crate::random::Random;
use tutti_timeline::{BeatRangeTracker, Transport};
use tutti_units::{Beat, Frame};

const ROUNDS: u64 = 500;

/// A loop that plays at a frame from 2^40 on, and a span of up to 3000 frames there.
fn far(random: &mut Random) -> (Transport, u64, u64) {
    let base = 1 << (40 + random.below(24));
    let since = random.below(2) * (base - random.below(100_000));
    let bpm = 30.37 + random.below(400) as f64;
    let end = 0.31 + random.below(40) as f64 * 0.1;
    let transport = playing(stopped(tempo(bpm)), since, 0.0)
        .with_loop(Some(region(0.0, end)))
        .unwrap();
    let from = base + random.below(1_000_000);
    (transport, from, from + 1 + random.below(3_000))
}

#[test]
fn a_jump_and_a_beat_are_found_in_the_span_asked_for() {
    let mut random = Random::new(7);
    for round in 0..ROUNDS {
        let (transport, start, to) = far(&mut random);
        for _ in 0..20 {
            let from = Frame::new(start + random.below(to - start));
            let jumped = transport.jumps_between(from, Frame::new(to));
            for &frame in jumped.frames() {
                assert!(
                    frame >= from && frame.get() < to,
                    "round {round}: {frame:?}"
                );
            }
            for beat in [0.1, 0.3] {
                let reached = transport.next_frame_at(Beat::new(beat), from);
                assert!(reached.is_none_or(|frame| frame >= from), "round {round}");
            }
        }
    }
}

#[test]
fn runs_and_passes_come_to_an_end() {
    let mut random = Random::new(7);
    for round in 0..ROUNDS {
        let (transport, from, to) = far(&mut random);
        let mut next = Frame::new(from);
        for run in transport.runs(Frame::new(from)..Frame::new(to)) {
            let frames = run.frames();
            assert_eq!(frames.start, next, "round {round}");
            assert!(!frames.is_empty(), "round {round}");
            next = frames.end;
        }
        assert_eq!(next.get(), to, "round {round}");

        // A pass takes one frame at least, and each has a start and an end.
        let mut tracker = BeatRangeTracker::new(Beat::new(0.1)..Beat::new(0.3)).unwrap();
        let most = 2 * (to - from) as usize + 1;
        let passes = tracker.follow(&transport, Frame::new(from)..Frame::new(to));
        assert!(passes.take(most + 1).count() <= most, "round {round}");
    }
}
