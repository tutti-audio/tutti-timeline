//! What a command about to be given takes back of what waits.

use crate::common::{beat, frame, length, playing, stopped, tempo};
use tutti_music::MeterMap;
use tutti_timeline::{At, Command, Machine, PlayState, StopMode, Transport};
use tutti_units::Frame;

const BEAT: u64 = 24_000;

fn song() -> Transport {
    playing(stopped(tempo(120.0)), 0, 0.0)
}

fn stop(mode: StopMode, at: At) -> Command {
    Command::Stop { at, mode }
}

fn pause(at: At) -> Command {
    stop(StopMode::Pause, at)
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

/// A play that waits far off, which a stop is undone by.
fn waiting_play() -> Command {
    play(At::Frame(frame(100 * BEAT)))
}

fn give(machine: &mut Machine, command: Command, from: u64) {
    let _ = machine.command(command, frame(from)).unwrap();
}

/// Returns whether giving `command` with `from` takes back a waiting play.
fn takes_back(machine: &Machine, command: &Command, from: u64) -> bool {
    let mut machine = machine.clone();
    give(&mut machine, waiting_play(), 0);
    let taken = machine.cancel_undoing_if(command, frame(from), |_, _| true);
    !taken.commands.is_empty()
}

#[test]
fn what_takes_effect_at_once_takes_back_however_it_is_timed() {
    let machine = Machine::new(song());
    for (at, from) in [
        (At::NextBlock, BEAT),
        (At::Frame(frame(10)), BEAT),
        (At::Beat(beat(0.5)), BEAT),
        (At::NextGrid(length(1.0)), BEAT),
        (At::NextBar, 4 * BEAT),
    ] {
        assert!(takes_back(&machine, &pause(at), from), "{at:?}");
    }
}

#[test]
fn what_is_timed_for_later_takes_nothing_back() {
    let machine = Machine::new(song());
    for at in [
        At::Frame(frame(5_000)),
        At::Beat(beat(2.0)),
        At::NextGrid(length(1.0)),
        At::NextBar,
    ] {
        assert!(!takes_back(&machine, &pause(at), 512), "{at:?}");
    }
}

#[test]
fn what_waits_is_taken_into_account() {
    let mut machine = Machine::new(song());
    // The beat has passed: the command is due with the seek, not after it.
    give(&mut machine, seek(0.0, At::NextBlock), BEAT);
    assert!(takes_back(&machine, &pause(At::Beat(beat(0.5))), BEAT));

    // A waiting seek lands past the beat on the frame the command is given for.
    let mut machine = Machine::new(song());
    give(&mut machine, seek(8.0, At::NextBlock), 512);
    assert!(takes_back(&machine, &pause(At::Beat(beat(4.0))), 512));

    let mut machine = Machine::new(stopped(tempo(120.0)));
    let at_beat = pause(At::Beat(beat(0.0)));
    assert!(!takes_back(&machine, &at_beat, 0));
    give(&mut machine, play(At::NextBlock), 0);
    assert!(takes_back(&machine, &at_beat, 0));
}

#[test]
fn a_from_behind_what_was_advanced_to_counts_as_that_frame() {
    let mut machine = Machine::new(song());
    give(&mut machine, seek(1.0, At::Frame(frame(1_000))), 0);
    machine.advance(frame(10_000));
    assert!(takes_back(&machine, &pause(At::NextBlock), 512));
    assert!(takes_back(&machine, &pause(At::Frame(frame(10_000))), 512));
    assert!(!takes_back(&machine, &pause(At::Frame(frame(10_001))), 512));
}

#[test]
fn a_full_queue_does_not_stop_it() {
    let mut machine = Machine::new(song());
    for _ in 0..Machine::CAPACITY {
        give(&mut machine, waiting_play(), 0);
    }
    let taken = machine.cancel_undoing_if(&pause(At::NextBlock), Frame::ZERO, |_, _| true);
    assert_eq!(taken.commands.len(), Machine::CAPACITY);
}

#[test]
fn a_command_that_would_be_refused_takes_nothing_back() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    give(&mut machine, pause(At::Frame(frame(BEAT))), 0);
    let refused = play(At::Beat(beat(0.0)));
    let taken = machine.cancel_undoing_if(&refused, Frame::ZERO, |_, _| true);
    assert!(taken.commands.is_empty());
    assert_eq!(machine.pending(), 1);
}

#[test]
fn only_what_the_predicate_allows_is_taken_back() {
    let mut machine = Machine::new(song());
    give(&mut machine, waiting_play(), 0);
    let mine = machine
        .command(seek(1.0, At::Frame(frame(BEAT))), Frame::ZERO)
        .unwrap()
        .id;
    let taken = machine.cancel_undoing_if(&pause(At::NextBlock), Frame::ZERO, |id, _| id == mine);
    assert_eq!(taken.commands.len(), 1);
    assert_eq!(taken.commands[0].id, mine);
    assert_eq!(machine.pending(), 1);
}

#[test]
fn each_command_takes_back_the_ones_that_would_undo_it() {
    let at = At::NextBlock;
    let later = At::Frame(frame(100 * BEAT));
    let given = |at| {
        [
            play(at),
            pause(at),
            stop(StopMode::Stop, at),
            seek(1.0, at),
            Command::Loop { region: None, at },
            Command::Tempo {
                map: tempo(90.0),
                at,
            },
            Command::Meter {
                map: MeterMap::default(),
                at,
            },
        ]
    };
    // Rows are the command given, columns the one waiting, in the order above.
    let expected = [
        [0, 1, 1, 0, 0, 0, 0],
        [1, 0, 0, 1, 0, 0, 0],
        [1, 0, 0, 1, 0, 0, 0],
        [0, 0, 0, 1, 0, 0, 0],
        [0, 0, 0, 0, 1, 0, 0],
        [0, 0, 0, 0, 0, 1, 0],
        [0, 0, 0, 0, 0, 0, 1],
    ];
    for (command, row) in given(at).into_iter().zip(expected) {
        for (waiting, is_taken) in given(later).into_iter().zip(row) {
            let mut machine = Machine::new(song());
            let _ = machine.command(waiting.clone(), Frame::ZERO).unwrap();
            let taken = machine.cancel_undoing_if(&command, Frame::ZERO, |_, _| true);
            assert_eq!(
                taken.commands.len(),
                is_taken,
                "{command:?} against {waiting:?}"
            );
        }
    }
}

#[test]
fn a_seek_lets_a_waiting_stop_stop_the_song() {
    let mut machine = Machine::new(song());
    give(&mut machine, play(At::NextBlock), 0);
    give(
        &mut machine,
        stop(StopMode::Stop, At::Frame(frame(1_000))),
        0,
    );
    let command = seek(8.0, At::NextBlock);
    assert!(!takes_back(&machine, &command, 512));
    give(&mut machine, command, 512);
    machine.advance(frame(1_000));
    let position = machine.position_at(frame(1_000)).unwrap();
    assert_eq!(position.state, PlayState::Stopped);
}

#[test]
fn what_is_due_with_the_command_is_not_taken_back() {
    for at in [At::NextBlock, At::Frame(frame(512))] {
        let mut machine = Machine::new(song());
        give(&mut machine, seek(8.0, at), 512);
        let taken = machine.cancel_undoing_if(&pause(At::NextBlock), frame(512), |_, _| true);
        assert!(taken.commands.is_empty(), "{at:?}");
    }
}

#[test]
fn what_the_command_waits_for_is_not_taken_back() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    give(&mut machine, play(At::NextBlock), 0);
    give(&mut machine, play(At::Frame(frame(BEAT))), 0);
    let stop = pause(At::Beat(beat(0.0)));
    let taken = machine.cancel_undoing_if(&stop, Frame::ZERO, |_, _| true);
    // Without the first play the stop would never take effect. The later one would undo it.
    assert_eq!(taken.commands.len(), 1);
    assert_eq!(taken.commands[0].command, play(At::Frame(frame(BEAT))));
    give(&mut machine, stop, 0);
    machine.advance(Frame::ZERO);
    assert_eq!(machine.finished().len(), 2);
}

#[test]
fn what_is_due_on_the_newest_frame_is_not_taken_back_with_an_older_from() {
    let mut machine = Machine::new(song());
    machine.advance(frame(1_000));
    give(&mut machine, seek(1.0, At::NextBlock), 1_000);
    let taken = machine.cancel_undoing_if(&pause(At::NextBlock), frame(500), |_, _| true);
    assert!(taken.commands.is_empty());
}
