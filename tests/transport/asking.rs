//! What a machine says of the commands it was given, and whether a transport plays in a range.

use tutti_timeline::{At, Command, CommandError, CommandId, Machine, StopMode};
use tutti_units::{Beat, Frame};

use crate::common::{beat, frame, region, stopped, tempo};

fn machine() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn give(machine: &mut Machine, command: Command) -> CommandId {
    machine.command(command, Frame::ZERO).unwrap().id
}

fn set_tempo(bpm: f64, at: At) -> Command {
    let map = tempo(bpm);
    Command::Tempo { map, at }
}

fn set_loop(end: f64, at: At) -> Command {
    let region = Some(region(0.0, end));
    Command::Loop { region, at }
}

fn play(at: u64) -> Command {
    let at = At::Frame(frame(at));
    Command::Play { at }
}

fn stop(at: u64) -> Command {
    let at = At::Frame(frame(at));
    let mode = StopMode::Pause;
    Command::Stop { at, mode }
}

#[test]
fn a_command_waits_until_it_is_advanced_to() {
    let mut machine = machine();
    let first = give(&mut machine, play(500));
    let second = give(&mut machine, stop(900));
    machine.advance(frame(499));
    assert!(machine.is_waiting(first) && machine.is_waiting(second));
    machine.advance(frame(500));
    assert!(!machine.is_waiting(first));
    assert!(machine.is_waiting(second));
}

#[test]
fn a_command_that_was_taken_back_does_not_wait() {
    let mut machine = machine();
    let kept = give(&mut machine, play(500));
    let taken = give(&mut machine, stop(900));
    let cancelled = machine.cancel_if(Frame::ZERO, |id, _| id == taken);
    assert_eq!(cancelled.commands.len(), 1);
    assert!(!machine.is_waiting(taken));
    assert!(machine.is_waiting(kept));
}

/// A stop at frame 100 cancels the play that waits for frame 500, once it is applied.
#[test]
fn a_play_that_a_stop_cancels_waits_until_the_stop_is_applied() {
    let mut machine = machine();
    let start = give(&mut machine, play(500));
    give(&mut machine, stop(100));
    machine.advance(frame(99));
    assert!(machine.is_waiting(start));
    machine.advance(frame(100));
    assert!(!machine.is_waiting(start));
}

#[test]
fn the_latest_tempo_and_loop_are_those_given_last_whatever_their_frames() {
    let mut machine = machine();
    assert_eq!(machine.latest_tempo_command(), None);
    assert_eq!(machine.latest_loop_command(), None);

    let later = At::Beat(beat(16.0));
    let waiting_tempo = give(&mut machine, set_tempo(60.0, later));
    let waiting_loop = give(&mut machine, set_loop(8.0, later));
    assert_eq!(machine.latest_tempo_command(), Some(waiting_tempo));
    assert_eq!(machine.latest_loop_command(), Some(waiting_loop));

    let tempo = give(&mut machine, set_tempo(90.0, At::NextBlock));
    let region = give(&mut machine, set_loop(4.0, At::NextBlock));
    // Another kind of command is neither.
    give(&mut machine, play(0));
    machine.advance(Frame::ZERO);
    assert!(machine.is_waiting(waiting_tempo) && !machine.is_waiting(tempo));
    assert_eq!(machine.latest_tempo_command(), Some(tempo));
    assert_eq!(machine.latest_loop_command(), Some(region));
}

#[test]
fn a_cancelled_command_stays_the_latest() {
    let mut machine = machine();
    let at = At::Frame(frame(500));
    let tempo = give(&mut machine, set_tempo(60.0, at));
    let region = give(&mut machine, set_loop(8.0, at));
    let cancelled = machine.cancel_if(Frame::ZERO, |_, _| true);
    assert_eq!(cancelled.commands.len(), 2);
    assert_eq!(machine.latest_tempo_command(), Some(tempo));
    assert_eq!(machine.latest_loop_command(), Some(region));
}

/// A loop of 0.001 beat is 24 frames at 120 beats per minute, under the block of 64, and a full
/// queue takes no more.
#[test]
fn a_refused_command_is_not_the_latest() {
    let mut machine = machine();
    let tempo = give(&mut machine, set_tempo(60.0, At::NextBlock));
    let region = give(&mut machine, set_loop(8.0, At::NextBlock));
    let short = machine.command(set_loop(0.001, At::NextBlock), Frame::ZERO);
    assert!(matches!(short, Err(CommandError::LoopTooShort { .. })));
    assert_eq!(machine.latest_loop_command(), Some(region));

    while machine.pending() < Machine::CAPACITY {
        give(&mut machine, stop(900));
    }
    let full = machine.command(set_tempo(90.0, At::NextBlock), Frame::ZERO);
    assert!(matches!(full, Err(CommandError::Full(_))));
    let full = machine.command(set_loop(4.0, At::NextBlock), Frame::ZERO);
    assert!(matches!(full, Err(CommandError::Full(_))));
    assert_eq!(machine.latest_tempo_command(), Some(tempo));
    assert_eq!(machine.latest_loop_command(), Some(region));
}

/// Playing from frame 500 up to the stop at frame 900.
#[test]
fn a_transport_plays_in_a_range_with_a_playing_frame() {
    let mut machine = machine();
    give(&mut machine, play(500));
    give(&mut machine, stop(900));
    let plays = |from: u64, to: u64| machine.transport().plays_in(frame(from)..frame(to));
    assert!(!plays(0, 500));
    assert!(plays(0, 501));
    assert!(plays(899, 2_000));
    assert!(!plays(900, 2_000));
    assert!(plays(0, 2_000));
    // No frame, also inside the playing ones.
    assert!(!plays(600, 600));
}

#[test]
fn a_transport_does_not_play_for_a_command_it_does_not_list() {
    let range = Frame::ZERO..frame(100_000);

    // A play that a stop on an earlier frame cancels.
    let mut machine = machine();
    give(&mut machine, play(500));
    give(&mut machine, stop(100));
    assert!(!machine.transport().plays_in(range.clone()));

    // A play that was taken back.
    let taken = give(&mut machine, play(700));
    let cancelled = machine.cancel_if(Frame::ZERO, |id, _| id == taken);
    assert_eq!(cancelled.commands.len(), 1);
    assert!(!machine.transport().plays_in(range.clone()));

    // A refused play, at a beat.
    let at = At::Beat(Beat::ZERO);
    assert!(machine.command(Command::Play { at }, Frame::ZERO).is_err());
    assert!(!machine.transport().plays_in(range));
}

/// The other order: what was given last still waits, and an earlier one is in force.
#[test]
fn a_command_that_still_waits_is_the_latest_when_given_last() {
    let mut machine = machine();
    let later = At::Beat(beat(16.0));
    let tempo = give(&mut machine, set_tempo(90.0, At::NextBlock));
    let region = give(&mut machine, set_loop(4.0, At::NextBlock));
    let waiting_tempo = give(&mut machine, set_tempo(60.0, later));
    let waiting_loop = give(&mut machine, set_loop(8.0, later));
    machine.advance(Frame::ZERO);
    assert!(!machine.is_waiting(tempo) && !machine.is_waiting(region));
    assert_eq!(machine.latest_tempo_command(), Some(waiting_tempo));
    assert_eq!(machine.latest_loop_command(), Some(waiting_loop));
}
