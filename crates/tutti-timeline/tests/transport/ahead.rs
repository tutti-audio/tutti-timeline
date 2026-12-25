//! What a snapshot says of the transport after its pending start or seek: whether it rolls,
//! and its runs. At 120 BPM and 48 kHz a beat is 24 000 frames.

use crate::common::*;
use assert_no_alloc::assert_no_alloc;
use tutti_timeline::{At, Command, Machine, PendingJump, Run, StopMode};

fn on(at: u64) -> At {
    At::Frame(frame(at))
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn stop(mode: StopMode, at: At) -> Command {
    Command::Stop { at, mode }
}

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn still() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn given(mut machine: Machine, commands: &[Command]) -> Machine {
    for command in commands {
        machine.command(command.clone(), frame(100)).unwrap();
    }
    machine
}

fn stated(machine: &Machine) -> PendingJump {
    machine.transport().pending_jump().expect("a pending jump")
}

/// A start rolls; a seek rolls if the transport is playing when it applies, after the stops
/// and starts before it and with those on its frame; the beat is where all of that leaves it.
#[test]
fn a_pending_jump_says_whether_the_transport_rolls_after_it() {
    let stop_at = |at| stop(StopMode::Stop, on(at));
    let pause_at = |at| stop(StopMode::Pause, on(at));
    let cases: [(Machine, Vec<Command>, f64, bool); 8] = [
        (still(), vec![play(on(500))], 0.0, true),
        (still(), vec![seek(8.0, on(500))], 8.0, false),
        (rolling(), vec![seek(8.0, on(500))], 8.0, true),
        (
            rolling(),
            vec![stop_at(400), seek(8.0, on(500))],
            8.0,
            false,
        ),
        (still(), vec![seek(8.0, on(500)), play(on(500))], 8.0, true),
        (still(), vec![play(on(500)), seek(8.0, on(500))], 8.0, true),
        (
            rolling(),
            vec![seek(8.0, on(500)), pause_at(500)],
            8.0,
            false,
        ),
        (
            rolling(),
            vec![seek(8.0, on(500)), stop_at(500)],
            0.0,
            false,
        ),
    ];
    for (case, (machine, commands, to, rolls)) in cases.into_iter().enumerate() {
        let jump = stated(&given(machine, &commands));
        assert_eq!(
            (jump.beat, jump.frame, jump.rolls),
            (beat(to), Some(frame(500)), rolls),
            "case {case}"
        );
    }
}

/// With no frame yet, a seek while stopped leaves the transport stopped, and one waiting on a
/// bar line that playback does not reach keeps rolling.
#[test]
fn a_pending_jump_with_no_frame_has_no_runs() {
    let waiting = seek(8.0, At::Beat(beat(2.0)));
    let machine = given(still(), &[waiting]);
    let jump = stated(&machine);
    assert_eq!((jump.frame, jump.rolls), (None, false));
    let runs = machine.transport().runs_after_jump(frame(0)..frame(64));
    assert!(runs.is_none());

    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(1.0, 3.0)))
        .unwrap();
    let jump = stated(&given(Machine::new(looped), &[seek(1.0, At::NextBar)]));
    assert_eq!((jump.frame, jump.rolls), (None, true));
    assert!(
        rolling()
            .transport()
            .runs_after_jump(frame(0)..frame(64))
            .is_none()
    );
}

#[test]
fn the_runs_after_a_seek_start_on_its_beat_and_frame() {
    let machine = given(rolling(), &[seek(8.0, on(500))]);
    let mut runs = machine
        .transport()
        .runs_after_jump(frame(500)..frame(600))
        .unwrap();
    let first = runs.next().unwrap();
    assert!(first.jumped());
    assert_eq!(first.frames(), frame(500)..frame(600));
    assert_eq!(first.beat_at(frame(500)), beat(8.0));
    // On the line through the run's first and last frame.
    assert!((first.beat_at(frame(24_500)) - beat(9.0)).get().abs() < 1e-9);
    assert_eq!(runs.next(), None);
}

/// The runs after the jump are those of the snapshot that applies it, in a tempo ramp (whose
/// cuts are counted from the frame the transport rolled on) and across a loop's wrap: for a
/// start, a seek while playing and while stopped, and a start after a stop.
#[test]
fn the_runs_after_a_jump_are_those_of_the_snapshot_that_applies_it() {
    let ramped = || stopped(ramp()).with_loop(Some(region(0.0, 6.0))).unwrap();
    let rolling = || Machine::new(playing(ramped(), 3, 0.0));
    let still = || Machine::new(ramped());
    let stop_at = stop(StopMode::Pause, on(400));
    let cases: [(Machine, Vec<Command>); 5] = [
        (still(), vec![play(on(1_000))]),
        (still(), vec![seek(5.5, on(1_000))]),
        (rolling(), vec![seek(5.5, on(1_000))]),
        (rolling(), vec![stop_at, play(on(1_000))]),
        (still(), vec![play(on(1_000)), seek(4.0, on(1_000))]),
    ];
    for (case, (machine, commands)) in cases.into_iter().enumerate() {
        let mut machine = given(machine, &commands);
        let span = frame(1_000)..frame(40_000);
        let ahead: Vec<Run> = {
            let transport = machine.transport();
            transport.runs_after_jump(span.clone()).unwrap().collect()
        };
        machine.advance(frame(400));
        let applied = machine.advance(frame(1_000)).expect("a change");
        let after: Vec<Run> = applied.runs(span).collect();
        assert_eq!(ahead, after, "case {case}");
    }
}

#[test]
fn the_runs_after_a_jump_allocate_nothing() {
    let looped = playing(stopped(ramp()), 0, 0.0)
        .with_loop(Some(region(0.0, 6.0)))
        .unwrap();
    let machine = given(Machine::new(looped), &[seek(5.5, on(1_000))]);
    let transport = machine.transport();
    let mut runs = 0;
    assert_no_alloc(|| {
        for block in 0..500 {
            let span = frame(1_000 + block * 512)..frame(1_512 + block * 512);
            for run in transport.runs_after_jump(span).unwrap() {
                runs += u64::from(run.beat_at(run.frames().start) >= beat(0.0));
            }
        }
    });
    assert!(runs >= 500);
}
