//! What became of each command, and the plays that a stop cancels.

use crate::common::*;
use tutti_timeline::{At, Command, CommandId, CommandOutcome, Machine, Playback, StopMode};
use tutti_units::Beat;

fn still() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn give(machine: &mut Machine, command: Command, now: u64) -> CommandId {
    machine.command(command, frame(now)).unwrap().id
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn stop(at: At) -> Command {
    let mode = StopMode::Pause;
    Command::Stop { at, mode }
}

fn on(at: u64) -> At {
    At::Frame(frame(at))
}

/// How the commands ended that the last `advance` ended.
fn ends(machine: &Machine) -> Vec<(CommandId, CommandOutcome)> {
    let finished = machine.finished().iter();
    finished.map(|end| (end.id, end.outcome)).collect()
}

fn applied(at: u64) -> CommandOutcome {
    CommandOutcome::Applied { frame: frame(at) }
}

fn is_playing(machine: &Machine) -> bool {
    matches!(machine.transport().playback(), Playback::Playing { .. })
}

#[test]
fn a_command_ends_once_on_its_frame() {
    let mut machine = still();
    let play = give(&mut machine, play(At::NextBar), 1_000);
    assert_eq!(ends(&machine), []);
    machine.advance(frame(95_999));
    assert_eq!(ends(&machine), []);
    machine.advance(frame(96_400));
    assert_eq!(ends(&machine), [(play, applied(96_000))]);
    machine.advance(frame(96_400));
    assert_eq!(ends(&machine), []);
}

/// At 60 BPM from beat 1 on, the bar line moves from frame 96 000 to 168 000.
#[test]
fn the_frame_is_that_of_the_tempo_in_force() {
    let mut machine = rolling();
    let seek = Command::Seek {
        to: beat(16.0),
        at: At::NextBar,
    };
    let seek = give(&mut machine, seek, 100);
    let map = tempo(60.0);
    let slower = give(
        &mut machine,
        Command::Tempo {
            map,
            at: on(24_000),
        },
        200,
    );
    machine.advance(frame(200_000));
    let expected = [(slower, applied(24_000)), (seek, applied(168_000))];
    assert_eq!(ends(&machine), expected);
}

#[test]
fn a_command_that_changes_nothing_ends_too() {
    let mut machine = rolling();
    let play = give(&mut machine, play(At::NextBlock), 100);
    assert_eq!(machine.advance(frame(100)), None);
    assert_eq!(ends(&machine), [(play, applied(100))]);
}

#[test]
fn a_late_command_ends_where_it_took_effect() {
    let mut machine = rolling();
    let stop = give(&mut machine, stop(on(10)), 500);
    machine.advance(frame(500));
    assert_eq!(ends(&machine), [(stop, applied(500))]);
}

/// The transport is stopped already, so the stop changes nothing but the plays that wait.
#[test]
fn a_stop_cancels_the_plays_that_wait() {
    let mut machine = still();
    let first = give(&mut machine, play(At::NextBar), 1_000);
    let second = give(&mut machine, play(At::NextGrid(length(1.0))), 1_000);
    let stop = give(&mut machine, stop(At::NextBlock), 2_000);
    assert!(machine.transport().next_change().is_none());

    machine.advance(frame(2_000));
    let cancelled = CommandOutcome::Cancelled;
    assert_eq!(
        ends(&machine),
        [
            (stop, applied(2_000)),
            (first, cancelled),
            (second, cancelled)
        ]
    );
    assert_eq!((machine.pending(), machine.deadline()), (0, None));
    machine.advance(frame(200_000));
    assert!(!is_playing(&machine));
}

/// While playing, a play that waits would start the transport again after the stop.
#[test]
fn a_stop_while_playing_cancels_the_plays_that_wait() {
    let mut machine = rolling();
    give(&mut machine, play(At::NextBar), 1_000);
    give(&mut machine, stop(At::NextBlock), 2_000);
    machine.advance(frame(200_000));
    assert!(!is_playing(&machine));
}

#[test]
fn a_play_given_after_the_stop_stays() {
    let mut machine = rolling();
    let stop = give(&mut machine, stop(on(5_000)), 100);
    let play = give(&mut machine, play(on(9_000)), 100);
    machine.advance(frame(10_000));
    assert_eq!(
        ends(&machine),
        [(stop, applied(5_000)), (play, applied(9_000))]
    );
    assert!(is_playing(&machine));
}

/// The stop cancels when it takes effect: a play due before it starts and is stopped.
#[test]
fn a_play_due_before_the_stop_plays_until_it() {
    let mut machine = still();
    let play = give(&mut machine, play(on(5_000)), 100);
    let stop = give(&mut machine, stop(on(29_000)), 100);
    machine.advance(frame(30_000));
    assert_eq!(
        ends(&machine),
        [(play, applied(5_000)), (stop, applied(29_000))]
    );
    assert_eq!(
        machine.transport().playback(),
        Playback::Stopped { beat: beat(1.0) }
    );
}

#[test]
fn a_stop_cancels_nothing_but_plays() {
    let mut machine = still();
    let seek = Command::Seek {
        to: beat(4.0),
        at: At::NextBar,
    };
    let seek = give(&mut machine, seek, 100);
    give(&mut machine, stop(At::NextBlock), 100);
    machine.advance(frame(96_000));
    assert!(ends(&machine).contains(&(seek, applied(96_000))));
    assert_ne!(
        machine.transport().position_at(frame(96_000)).beat,
        Beat::ZERO
    );
}

/// A full queue ends in one call and the next command is given before another `advance`.
#[test]
fn a_full_queue_ends_in_one_call() {
    let mut machine = still();
    let mut ids: Vec<_> = (1..Machine::CAPACITY)
        .map(|_| give(&mut machine, play(At::NextBar), 0))
        .collect();
    ids.push(give(&mut machine, stop(At::NextBlock), 0));
    machine.advance(frame(0));
    // The bar line is on frame 0 too, so the plays apply before the stop.
    let ended: Vec<_> = machine.finished().iter().map(|end| end.id).collect();
    assert_eq!(ended, ids);
    let next = give(&mut machine, play(At::NextBar), 1);
    assert!(ids.iter().all(|id| *id < next));
    assert_eq!(machine.finished().len(), Machine::CAPACITY);
}

/// A late command takes its turn by when it was given, not by the time it names: the end is the
/// same as with an `advance` between the two.
#[test]
fn a_late_command_applies_in_the_order_given() {
    let run = |first: Command, second: Command, between: bool| {
        let mut machine = still();
        let mut all = Vec::new();
        give(&mut machine, first, 1_000);
        if between {
            machine.advance(frame(1_000));
            all.extend(machine.finished().iter().map(|end| end.outcome));
        }
        give(&mut machine, second, 1_000);
        machine.advance(frame(1_000));
        all.extend(machine.finished().iter().map(|end| end.outcome));
        (all, is_playing(&machine))
    };
    for between in [false, true] {
        let late_play = run(stop(At::NextBlock), play(on(10)), between);
        assert_eq!(late_play, (vec![applied(1_000); 2], true), "{between}");
        let late_stop = run(play(At::NextBlock), stop(on(10)), between);
        assert_eq!(late_stop, (vec![applied(1_000); 2], false), "{between}");
    }
}
