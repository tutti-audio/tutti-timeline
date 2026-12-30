//! `Machine::steps`: every command that has a frame.

use crate::common::*;
use tutti_timeline::{At, Command, CommandId, CommandResult, Machine, StopMode};
use tutti_units::{Frame, Samples};

fn play(at: At) -> Command {
    Command::Play { at }
}

fn pause(at: At) -> Command {
    Command::Stop {
        at,
        mode: StopMode::Pause,
    }
}

fn give(machine: &mut Machine, command: Command) -> CommandId {
    machine.command(command, Frame::ZERO).unwrap().id
}

fn listed(machine: &Machine) -> Vec<(CommandId, Frame, CommandResult)> {
    machine
        .steps()
        .map(|step| (step.id, step.frame, step.result))
        .collect()
}

fn applied(id: CommandId, on: u64) -> (CommandId, Frame, CommandResult) {
    let frame = frame(on);
    (id, frame, CommandResult::Applied { frame })
}

#[test]
fn the_steps_over_and_waiting_are_listed_in_the_order_of_their_frames() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    machine.set_history_length(Samples::new(10_000));
    // Given in another order than they take effect.
    let late = give(&mut machine, pause(At::Frame(frame(900))));
    let early = give(&mut machine, play(At::Frame(frame(100))));
    let expected = vec![applied(early, 100), applied(late, 900)];
    assert_eq!(listed(&machine), expected);

    machine.advance(frame(100));
    assert_eq!(listed(&machine), expected);
    machine.advance(frame(900));
    assert_eq!(listed(&machine), expected);
    let newest = machine.steps().next_back().unwrap();
    assert_eq!(newest.id, late);
    assert_eq!(newest.command, &pause(At::Frame(frame(900))));
}

#[test]
fn a_cancelled_command_is_listed_and_one_taken_back_is_not() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let cancelled = give(&mut machine, play(At::Frame(frame(900))));
    let taken = give(&mut machine, pause(At::Frame(frame(2_000))));
    let stop = give(&mut machine, pause(At::Frame(frame(500))));
    let _ = machine.cancel_if(Frame::ZERO, |id, _| id == taken);
    let expected = vec![
        applied(stop, 500),
        (cancelled, frame(500), CommandResult::Cancelled),
    ];
    assert_eq!(listed(&machine), expected);
    let step = machine.steps().last().unwrap();
    assert_eq!(step.command, &play(At::Frame(frame(900))));
}

#[test]
fn a_command_without_a_frame_is_not_listed() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let seek = Command::Seek {
        to: beat(0.0),
        at: At::Beat(beat(2.0)),
    };
    give(&mut machine, seek);
    assert_eq!((machine.pending(), machine.steps().count()), (1, 0));
}

#[test]
fn a_command_that_is_over_stays_listed_as_long_as_it_is_kept() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let play = give(&mut machine, play(At::Frame(frame(100))));
    // Ended by the last `advance`, so kept though no history is.
    machine.advance(frame(100));
    assert_eq!(listed(&machine), vec![applied(play, 100)]);
    machine.advance(frame(200));
    assert_eq!(listed(&machine), vec![]);
}
