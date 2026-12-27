//! What a machine says was playing on frames that are over.

use crate::common::{beat, frame, playing, stopped, tempo};
use tutti_timeline::{At, Command, Machine, PlayState, StopMode};
use tutti_units::{Frame, Samples};

/// Playing from frame 0 at 120 BPM, keeping `length` frames.
fn machine(length: usize) -> Machine {
    let mut machine = Machine::new(playing(stopped(tempo(120.0)), 0, 0.0));
    machine.set_history_length(Samples::new(length));
    machine
}

/// Gives `command` and advances to the frame it is timed at.
fn give(machine: &mut Machine, command: Command) {
    let At::Frame(on) = command.at() else {
        panic!("timed at a frame");
    };
    let _ = machine.command(command, Frame::ZERO).unwrap();
    machine.advance(on);
}

fn pause(on: u64) -> Command {
    let at = At::Frame(frame(on));
    Command::Stop {
        at,
        mode: StopMode::Pause,
    }
}

fn play(on: u64) -> Command {
    Command::Play {
        at: At::Frame(frame(on)),
    }
}

fn state(machine: &Machine, on: u64) -> Option<PlayState> {
    machine
        .position_at(frame(on))
        .map(|position| position.state)
}

#[test]
fn it_answers_with_what_was_in_force_on_each_frame() {
    let mut machine = machine(10_000);
    give(&mut machine, pause(1_000));
    give(&mut machine, play(2_000));
    give(
        &mut machine,
        Command::Tempo {
            map: tempo(60.0),
            at: At::Frame(frame(3_000)),
        },
    );

    for (on, expected, bpm) in [
        (0, PlayState::Playing, 120.0),
        (999, PlayState::Playing, 120.0),
        (1_000, PlayState::Stopped, 120.0),
        (1_999, PlayState::Stopped, 120.0),
        (2_000, PlayState::Playing, 120.0),
        (2_999, PlayState::Playing, 120.0),
        (3_000, PlayState::Playing, 60.0),
        (9_000, PlayState::Playing, 60.0),
    ] {
        let position = machine.position_at(frame(on)).unwrap();
        assert_eq!(position.frame, frame(on));
        assert_eq!(position.state, expected, "frame {on}");
        assert_eq!(position.tempo.get(), bpm, "frame {on}");
    }
    // The transport in force claims to have played before its time.
    assert_eq!(
        machine.transport().position_at(frame(999)).tempo.get(),
        60.0
    );
}

#[test]
fn what_is_older_than_the_length_is_not_known() {
    let mut machine = machine(500);
    give(&mut machine, pause(1_000));
    give(&mut machine, play(2_000));
    assert_eq!(state(&machine, 1_499), None);
    assert_eq!(state(&machine, 1_500), Some(PlayState::Stopped));

    machine.advance(frame(3_000));
    assert_eq!(state(&machine, 2_499), None);
    assert_eq!(state(&machine, 2_500), Some(PlayState::Playing));
}

#[test]
fn without_a_history_only_the_frames_since_the_last_change_are_known() {
    let mut machine = machine(0);
    assert_eq!(state(&machine, 0), Some(PlayState::Playing));
    give(&mut machine, pause(1_000));
    assert_eq!(state(&machine, 999), None);
    assert_eq!(state(&machine, 1_000), Some(PlayState::Stopped));
}

#[test]
fn a_length_given_later_does_not_bring_anything_back() {
    let mut machine = machine(0);
    give(&mut machine, pause(1_000));
    machine.set_history_length(Samples::new(10_000));
    assert_eq!(state(&machine, 999), None);
    give(&mut machine, play(2_000));
    assert_eq!(state(&machine, 999), None);
    assert_eq!(state(&machine, 1_999), Some(PlayState::Stopped));

    machine.set_history_length(Samples::ZERO);
    assert_eq!(state(&machine, 1_999), None);
    machine.set_history_length(Samples::new(10_000));
    assert_eq!(state(&machine, 1_999), None);
}

#[test]
fn looking_ahead_records_nothing() {
    let mut machine = machine(10_000);
    let _ = machine.command(pause(1_000), Frame::ZERO).unwrap();
    let early = pause(500);
    let _ = machine.cancel_undoing_if(&early, Frame::ZERO, |_, _| false);
    let _ = machine.cancel_if(frame(2_000), |_, _| false);
    // Nothing was advanced, so the frames before the pause are the transport's own.
    assert_eq!(state(&machine, 999), Some(PlayState::Playing));
    assert_eq!(state(&machine, 1_000), Some(PlayState::Stopped));
}

#[test]
fn spans_cut_at_every_change_past_and_queued() {
    let mut machine = machine(10_000);
    give(&mut machine, pause(1_000));
    give(&mut machine, play(2_000));
    let _ = machine.command(pause(3_000), frame(2_000)).unwrap();

    let spans: Vec<_> = machine
        .spans(frame(500)..frame(4_000))
        .map(|(span, transport)| {
            let state = transport.position_at(span.start).state;
            (span.start.get(), span.end.get(), state)
        })
        .collect();
    assert_eq!(
        spans,
        [
            (500, 1_000, PlayState::Playing),
            (1_000, 2_000, PlayState::Stopped),
            (2_000, 3_000, PlayState::Playing),
            (3_000, 4_000, PlayState::Stopped),
        ]
    );
}

#[test]
fn spans_leave_out_what_is_not_known() {
    let mut machine = machine(500);
    give(&mut machine, pause(1_000));
    let spans: Vec<_> = machine
        .spans(Frame::ZERO..frame(1_200))
        .map(|(span, _)| (span.start.get(), span.end.get()))
        .collect();
    assert_eq!(spans, [(500, 1_000), (1_000, 1_200)]);
}

#[test]
fn a_shorter_length_forgets_for_good() {
    let mut machine = machine(10_000);
    give(&mut machine, pause(1_000));
    give(&mut machine, play(2_000));
    machine.advance(frame(3_000));
    machine.set_history_length(Samples::new(500));
    machine.set_history_length(Samples::new(10_000));
    assert_eq!(state(&machine, 2_499), None);
    assert_eq!(state(&machine, 1_999), None);
    assert_eq!(state(&machine, 500), None);
    assert_eq!(state(&machine, 2_500), Some(PlayState::Playing));
}

#[test]
fn what_is_behind_an_advance_does_not_change() {
    let mut machine = machine(20_000);
    machine.advance(frame(10_000));
    let id = machine.command(pause(500), Frame::ZERO).unwrap().id;
    machine.advance(frame(10_000));
    assert_eq!(machine.finished()[0].id, id);
    assert_eq!(state(&machine, 700), Some(PlayState::Playing));
    assert_eq!(state(&machine, 9_999), Some(PlayState::Playing));
    assert_eq!(state(&machine, 10_000), Some(PlayState::Stopped));
}

/// A command that waited from before an advance, and is brought forward by a cancel.
#[test]
fn a_cancel_does_not_bring_a_change_behind_an_advance() {
    let mut machine = machine(20_000);
    let slower = Command::Tempo {
        map: tempo(1.0),
        at: At::Frame(frame(20_000)),
    };
    let id = machine.command(slower, Frame::ZERO).unwrap().id;
    let at = At::Beat(beat(0.5));
    let stop = Command::Seek { to: beat(0.0), at };
    let _ = machine.command(stop, Frame::ZERO).unwrap();
    machine.advance(frame(10_000));
    let _ = machine.cancel_if(frame(10_000), |waiting, _| waiting == id);
    let next = machine.transport().next_change().map(|(on, _)| on);
    assert!(next.is_none_or(|on| on >= frame(10_000)), "{next:?}");
}
