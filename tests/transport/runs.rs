//! A span cut into runs: each reads as `position_at` does, and is cut where the position stops
//! moving evenly.

use crate::common::*;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_timeline::{At, Command, Machine, Run, RunCursor, StopMode, Transport};
use tutti_units::{Beat, BeatDuration, Frame, SampleRate, Samples, Seconds};

fn runs(transport: &Transport, from: u64, to: u64) -> Vec<Run> {
    transport.runs(frame(from)..frame(to)).collect()
}

/// The runs' bounds, as `(first, end)`.
fn bounds(runs: &[Run]) -> Vec<(u64, u64)> {
    runs.iter()
        .map(|run| (run.frames().start.get(), run.frames().end.get()))
        .collect()
}

/// Reads `from..to` in blocks of `block` frames and checks each run against `position_at`: the
/// runs cover the span, the beat is that of the reading on a run's first and last frame, the
/// seconds are the reading's on every frame, and a run jumped where the count moved.
fn check_against_readings(transport: &Transport, from: u64, to: u64, block: u64) {
    let map = transport.tempo_map();
    for start in (from..to).step_by(block as usize) {
        let end = (start + block).min(to);
        let mut next = start;
        for run in transport.runs(frame(start)..frame(end)) {
            let (first, past) = (run.frames().start.get(), run.frames().end.get());
            assert_eq!(first, next, "a gap or an overlap");
            assert!(past > first && past <= end, "frames {first}..{past}");
            next = past;
            for at in [first, past - 1] {
                let read = transport.position_at(frame(at)).beat;
                let got = run.beat_at(frame(at));
                assert!(
                    (got - read).get().abs() < 1e-9,
                    "frame {at}: {got:?}, read {read:?}"
                );
            }
            for at in first..past {
                let position = transport.position_at(frame(at));
                let seconds = map.seconds_at(position.beat);
                let got = run.seconds_at(frame(at));
                assert!(
                    (got - seconds).get().abs() < 1e-9,
                    "frame {at}: {got:?}, read {seconds:?}"
                );
                if at > 0 {
                    let moved = position.jumps != transport.position_at(frame(at - 1)).jumps;
                    assert_eq!(moved, at == first && run.jumped(), "frame {at}");
                }
            }
        }
        assert_eq!(next, end, "the block is covered");
    }
}

#[test]
fn runs_read_as_position_at_does_over_loops_ramps_and_blocks() {
    let meter = meter(&[(0.0, 4, 4)]);
    let looped = playing(Transport::new(ramp(), meter, RATE, BLOCK), 100, 0.5)
        .with_loop(Some(region(1.0, 2.25)))
        .unwrap();
    for block in [64, 511, 7] {
        check_against_readings(&looped, 100, 80_000, block);
    }
    check_against_readings(&playing(stopped(tempo(123.0)), 0, 0.0), 0, 30_000, 512);
    check_against_readings(&stopped(ramp()), 0, 1_000, 64);
}

/// At a constant tempo the line is the position on every frame: 24 000 frames a beat.
#[test]
fn a_run_at_a_constant_tempo_is_exact_on_every_frame() {
    let transport = playing(stopped(tempo(120.0)), 0, 0.0);
    let [run] = runs(&transport, 0, 48_000)[..] else {
        panic!("one run");
    };
    for at in 0..48_000 {
        let beat = run.beat_at(frame(at)).get();
        assert!((beat - at as f64 / 24_000.0).abs() < 1e-12, "frame {at}");
    }
    assert_eq!(run.seconds_at(frame(24_000)), Seconds::new(0.5));
    assert_eq!(run.beats_per_frame(), BeatDuration::new(1.0 / 24_000.0));
    assert_eq!(run.seconds_per_frame(), Seconds::new(1.0 / 48_000.0));
}

#[test]
fn a_wrap_is_cut_on_its_frame() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(0.0, 4.0)))
        .unwrap();
    let cut = runs(&looped, 95_900, 96_100);
    assert_eq!(bounds(&cut), [(95_900, 96_000), (96_000, 96_100)]);
    assert_eq!([cut[0].jumped(), cut[1].jumped()], [false, true]);
    assert_eq!(cut[1].beat_at(frame(96_000)), Beat::ZERO);
    let on = runs(&looped, 96_000, 96_010);
    assert!(on[0].jumped(), "a wrap on the span's first frame");
}

#[test]
fn a_seek_is_cut_on_its_frame() {
    let mut machine = Machine::new(playing(stopped(tempo(120.0)), 0, 0.0));
    let seek = Command::Seek {
        to: beat(8.0),
        at: At::Frame(frame(30_000)),
    };
    machine.command(seek, frame(0)).unwrap();
    let sought = machine.advance(frame(30_000)).unwrap().clone();
    let cut = runs(&sought, 29_900, 30_100);
    assert_eq!(bounds(&cut), [(29_900, 30_000), (30_000, 30_100)]);
    assert_eq!([cut[0].jumped(), cut[1].jumped()], [false, true]);
    // The frames before the seek read as its frame does: they do not move.
    assert_eq!(cut[0].beats_per_frame(), BeatDuration::new(0.0));
    assert_eq!(cut[0].beat_at(frame(29_900)), beat(8.0));
    assert_eq!(cut[1].beat_at(frame(30_000)), beat(8.0));
    assert!(runs(&sought, 30_000, 30_010)[0].jumped());

    // A stopped transport's seek is a jump too, as `jumps_between` lists it.
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let seek = Command::Seek {
        to: beat(2.0),
        at: At::NextBlock,
    };
    machine.command(seek, frame(500)).unwrap();
    let sought = machine.advance(frame(500)).unwrap();
    let cut = runs(sought, 400, 600);
    assert_eq!(bounds(&cut), [(400, 500), (500, 600)]);
    assert!(cut[1].jumped());
}

/// A loop as short as the largest block, out of step with the blocks: one wrap a block.
#[test]
fn a_loop_of_the_largest_block_is_cut_once_a_block() {
    let beats = |frames: f64| frames / 24_000.0;
    let looped = playing(stopped(tempo(120.0)), 7, 0.0)
        .with_loop(Some(region(1.0, 1.0 + beats(64.0))))
        .unwrap();
    // The first lap is the run-in: 24 064 frames from beat 0 to the loop's end.
    let wrap = 7 + 24_064;
    for k in 0..100 {
        let start = wrap - 10 + k * 64;
        let cut = runs(&looped, start, start + 64);
        let on = wrap + k * 64;
        assert_eq!(bounds(&cut), [(start, on), (on, start + 64)], "block {k}");
        assert!(cut[1].jumped());
        assert!((cut[1].beat_at(frame(on)) - beat(1.0)).get().abs() < 1e-9);
    }
    check_against_readings(&looped, wrap - 100, wrap + 1_000, 64);
}

#[test]
fn a_run_ends_before_the_first_frame_of_a_tempo_point() {
    let points = |at: f64| {
        TempoMap::new([
            TempoPoint::step(Beat::ZERO, bpm(120.0)),
            TempoPoint::step(beat(at), bpm(90.0)),
        ])
        .unwrap()
    };
    let cut = runs(&playing(stopped(points(1.0)), 0, 0.0), 23_000, 25_000);
    assert_eq!(bounds(&cut), [(23_000, 24_000), (24_000, 25_000)]);
    assert!(!cut[1].jumped(), "the position is continuous");
    // The point is 24 000.24 frames on.
    let between = playing(stopped(points(1.000_01)), 0, 0.0);
    let cut = runs(&between, 23_000, 25_000);
    assert_eq!(bounds(&cut), [(23_000, 24_001), (24_001, 25_000)]);
    check_against_readings(&between, 23_990, 24_010, 64);
    // Two points less than a frame apart: one cut for both.
    let close = TempoMap::new([
        TempoPoint::step(Beat::ZERO, bpm(120.0)),
        TempoPoint::step(beat(1.000_01), bpm(90.0)),
        TempoPoint::step(beat(1.000_02), bpm(150.0)),
    ])
    .unwrap();
    let cut = runs(&playing(stopped(close), 0, 0.0), 23_000, 25_000);
    assert_eq!(bounds(&cut), [(23_000, 24_001), (24_001, 25_000)]);
}

/// The frames that end a run, inside `from..to`.
fn ends(transport: &Transport, from: u64, to: u64) -> Vec<u64> {
    let mut ends: Vec<u64> = bounds(&runs(transport, from, to))
        .into_iter()
        .map(|(_, end)| end)
        .collect();
    ends.pop();
    ends
}

#[test]
fn a_ramp_is_cut_every_64_frames_from_the_roll_frame() {
    let transport = playing(stopped(ramp()), 10, 0.0);
    assert_eq!(transport.roll_frame(), Some(frame(10)));
    assert_eq!(ends(&transport, 100, 400), [138, 202, 266, 330, 394]);
    // Past the ramp's end, at beat 8, one run.
    let long = runs(&transport, 1_000_000, 1_000_500);
    assert_eq!(long.len(), 1);
}

#[test]
fn the_roll_frame_stays_through_edits_and_seeks_and_a_play_sets_it() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    assert_eq!(machine.transport().roll_frame(), None);
    let mut apply = |command: Command, now: u64| {
        machine.command(command, frame(now)).unwrap();
        machine.advance(frame(now)).expect("a change").clone()
    };
    let at = At::NextBlock;
    let playing = apply(Command::Play { at }, 10);
    assert_eq!(playing.roll_frame(), Some(frame(10)));
    let edited = apply(Command::Tempo { map: ramp(), at }, 1_000);
    let region = Some(region(0.0, 16.0));
    let looped = apply(Command::Loop { region, at }, 2_000);
    let sought = apply(Command::Seek { to: beat(1.0), at }, 3_000);
    for transport in [&edited, &looped, &sought] {
        assert_eq!(transport.roll_frame(), Some(frame(10)));
    }
    // The grid is the roll's, not the snapshot's: 10 + 64 k.
    assert_eq!(ends(&sought, 3_000, 3_200), [3_018, 3_082, 3_146]);
    let mode = StopMode::Pause;
    assert_eq!(apply(Command::Stop { at, mode }, 4_000).roll_frame(), None);
    assert_eq!(
        apply(Command::Play { at }, 5_000).roll_frame(),
        Some(frame(5_000))
    );
}

/// A ramp from 60 or 240 BPM to the other lasting a tenth of a second, against the closed form
/// of the tempo integral: tempo linear in time, `b = r0 t + a t^2 / 2`; linear in beats,
/// `b = r0 (e^(g t) - 1) / g`. Rates are beats a second.
#[test]
fn a_run_in_a_ramp_is_within_a_frame_of_the_tempo_integral() {
    const LENGTH: f64 = 0.1;
    for (r0, r1) in [(1.0_f64, 4.0_f64), (4.0, 1.0)] {
        let a = (r1 - r0) / LENGTH;
        let g = (r1 / r0).ln() / LENGTH;
        let linear_in_time = (
            TempoPoint::ramp_time(Beat::ZERO, bpm(60.0 * r0)),
            (r0 + r1) / 2.0 * LENGTH,
            Box::new(move |t: f64| (r0 * t + a * t * t / 2.0, r0 + a * t))
                as Box<dyn Fn(f64) -> (f64, f64)>,
        );
        let linear_in_beats = (
            TempoPoint::ramp_beats(Beat::ZERO, bpm(60.0 * r0)),
            (r1 - r0) / g,
            Box::new(move |t: f64| (r0 * (g * t).exp_m1() / g, r0 * (g * t).exp()))
                as Box<dyn Fn(f64) -> (f64, f64)>,
        );
        for (first, beats, integral) in [linear_in_time, linear_in_beats] {
            let map = TempoMap::new([first, TempoPoint::step(beat(beats), bpm(60.0 * r1))]);
            let map = map.unwrap();
            for rate in [16_000.0, 48_000.0] {
                let transport = Transport::new(
                    map.clone(),
                    Default::default(),
                    SampleRate::new(rate).unwrap(),
                    Samples::new(64),
                );
                let transport = playing(transport, 17, 0.0);
                let last = 17 + (LENGTH * rate) as u64;
                let mut worst: f64 = 0.0;
                for run in transport.runs(frame(17)..frame(last)) {
                    for at in run.frames().start.get()..run.frames().end.get() {
                        let (expected, per_second) = integral((at - 17) as f64 / rate);
                        let error = run.beat_at(Frame::new(at)).get() - expected;
                        worst = worst.max((error * rate / per_second).abs());
                    }
                }
                assert!(worst < 1.0, "{r0} to {r1} at {rate}: {worst} frames");
            }
        }
    }
}

#[test]
fn a_cursor_reports_a_seek_taken_into_force_between_two_spans() {
    let before = playing(stopped(tempo(120.0)), 0, 0.0);
    let mut cursor = RunCursor::default();
    let mut jumped = |transport: &Transport, from: u64, to: u64| -> Vec<u64> {
        cursor
            .runs(transport, frame(from)..frame(to))
            .filter(Run::jumped)
            .map(|run| run.frames().start.get())
            .collect()
    };
    assert_eq!(jumped(&before, 0, 64), [0; 0]);
    let mut machine = Machine::new(before.clone());
    let seek = Command::Seek {
        to: beat(8.0),
        at: At::NextBlock,
    };
    machine.command(seek, frame(64)).unwrap();
    let sought = machine.advance(frame(64)).unwrap().clone();
    assert_eq!(jumped(&sought, 64, 128), [64]);
    assert_eq!(jumped(&sought, 128, 192), [0; 0]);
    // An empty span is not remembered.
    assert_eq!(jumped(&before, 192, 192), [0; 0]);
    assert_eq!(jumped(&sought, 192, 256), [0; 0]);
}

#[test]
fn a_cursor_reports_a_wrap_on_a_spans_first_frame() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(0.0, 4.0)))
        .unwrap();
    let mut cursor = RunCursor::default();
    let first: Vec<_> = cursor.runs(&looped, frame(95_936)..frame(96_000)).collect();
    assert!(!first[0].jumped());
    let second: Vec<_> = cursor.runs(&looped, frame(96_000)..frame(96_064)).collect();
    assert!(second[0].jumped());
    // The span before the first is not known.
    let fresh = RunCursor::default()
        .runs(&looped, frame(96_000)..frame(96_064))
        .next()
        .unwrap();
    assert!(!fresh.jumped());
}

#[test]
fn a_stopped_transport_is_one_run_that_does_not_move() {
    let transport = stopped(ramp());
    let [run] = runs(&transport, 5, 1_000)[..] else {
        panic!("one run");
    };
    assert_eq!(run.frames(), frame(5)..frame(1_000));
    assert_eq!(run.beats_per_frame(), BeatDuration::new(0.0));
    assert_eq!(run.seconds_per_frame(), Seconds::new(0.0));
    assert!(runs(&transport, 5, 5).is_empty());
}
