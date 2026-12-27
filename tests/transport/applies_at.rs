//! The frame a command would take effect on, and which commands undo it.

use crate::common::{beat, frame, length, playing, region, stopped, tempo};
use tutti_music::MeterMap;
use tutti_timeline::{At, Command, CommandError, Machine, StopMode, Transport};
use tutti_units::Frame;

const BEAT: u64 = 24_000;

fn song() -> Transport {
    playing(stopped(tempo(120.0)), 0, 0.0)
}

fn stop(at: At) -> Command {
    Command::Stop {
        at,
        mode: StopMode::Stop,
    }
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn applies_at(machine: &Machine, command: &Command, from: u64) -> Option<u64> {
    let at = machine.applies_at(command, frame(from)).unwrap();
    at.map(Frame::get)
}

/// Gives `command` and advances block by block until it has applied.
fn applied_on(mut machine: Machine, command: Command, from: u64) -> Option<u64> {
    let id = machine.command(command, frame(from)).unwrap().id;
    for block in 0..2_000 {
        machine.advance(frame(from + block * 512));
        for finished in machine.finished() {
            if finished.id == id
                && let tutti_timeline::CommandResult::Applied { .. } = finished.result
            {
                return Some(from + block * 512);
            }
        }
    }
    None
}

#[test]
fn what_takes_effect_at_once_gives_from_however_it_is_timed() {
    let machine = Machine::new(song());
    for at in [
        At::NextBlock,
        At::Frame(frame(10)),
        At::Beat(beat(0.5)),
        At::NextGrid(length(1.0)),
        At::NextBar,
    ] {
        let from = match at {
            At::NextGrid(_) => BEAT,
            At::NextBar => 4 * BEAT,
            _ => BEAT,
        };
        assert_eq!(applies_at(&machine, &stop(at), from), Some(from), "{at:?}");
    }
}

#[test]
fn a_later_time_gives_its_frame() {
    let machine = Machine::new(song());
    for (at, expected) in [
        (At::Frame(frame(5_000)), 5_000),
        (At::Beat(beat(2.0)), 2 * BEAT),
        (At::NextGrid(length(1.0)), BEAT),
        (At::NextBar, 4 * BEAT),
    ] {
        assert_eq!(
            applies_at(&machine, &stop(at), 512),
            Some(expected),
            "{at:?}"
        );
    }
}

#[test]
fn what_waits_moves_it() {
    let mut machine = Machine::new(song());
    let _ = machine
        .command(seek(1.0, At::Frame(frame(BEAT))), Frame::ZERO)
        .unwrap();
    // The seek takes the song back a beat short of nothing, so beat 3 is two beats after it.
    assert_eq!(
        applies_at(&machine, &stop(At::Beat(beat(3.0))), 0),
        Some(3 * BEAT)
    );
    let _ = machine
        .command(seek(0.0, At::Frame(frame(2 * BEAT))), Frame::ZERO)
        .unwrap();
    assert_eq!(
        applies_at(&machine, &stop(At::Beat(beat(3.0))), 0),
        Some(5 * BEAT)
    );
}

#[test]
fn a_waiting_play_lets_a_stopped_song_reach_a_beat() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let at_beat = stop(At::Beat(beat(1.0)));
    assert_eq!(applies_at(&machine, &at_beat, 0), None);
    let _ = machine
        .command(play(At::Frame(frame(1_000))), Frame::ZERO)
        .unwrap();
    assert_eq!(applies_at(&machine, &at_beat, 0), Some(1_000 + BEAT));
}

#[test]
fn it_agrees_with_what_advancing_does() {
    let commands = [
        seek(1.0, At::Frame(frame(BEAT))),
        Command::Loop {
            region: Some(region(0.0, 2.0)),
            at: At::Beat(beat(1.5)),
        },
        Command::Tempo {
            map: tempo(60.0),
            at: At::NextBar,
        },
    ];
    let mut machine = Machine::new(song());
    for command in commands {
        let _ = machine.command(command, Frame::ZERO).unwrap();
    }
    for at in [
        At::Beat(beat(0.5)),
        At::Beat(beat(1.75)),
        At::NextBar,
        At::NextGrid(length(0.25)),
        At::Frame(frame(100_000)),
    ] {
        for from in [0, 512, 30_208, 96_256] {
            let command = stop(at);
            let said = applies_at(&machine, &command, from);
            let done = applied_on(machine.clone(), command, from);
            // Advancing in blocks sees it on the first block at or after its frame.
            let block = said.map(|said| from + (said - from).div_ceil(512) * 512);
            assert_eq!(done, block, "{at:?} from {from}");
        }
    }
}

#[test]
fn it_changes_nothing_and_a_full_queue_does_not_refuse_it() {
    let mut machine = Machine::new(song());
    for _ in 0..Machine::CAPACITY {
        let _ = machine
            .command(stop(At::Frame(frame(BEAT))), Frame::ZERO)
            .unwrap();
    }
    assert!(matches!(
        machine.command(play(At::NextBlock), Frame::ZERO),
        Err(CommandError::Full(_))
    ));
    assert_eq!(applies_at(&machine, &play(At::NextBlock), 0), Some(0));
    assert_eq!(machine.pending(), Machine::CAPACITY);
}

#[test]
fn a_command_that_would_be_refused_is_refused() {
    let machine = Machine::new(song());
    let command = play(At::Beat(beat(1.0)));
    assert_eq!(
        machine.applies_at(&command, Frame::ZERO),
        Err(CommandError::PlayAtBeat(command))
    );
}

#[test]
fn each_command_is_undone_by_the_ones_that_take_it_back() {
    let at = At::NextBlock;
    let commands = [
        play(at),
        stop(at),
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
    ];
    // Rows are the earlier command, columns the later, in the order above.
    let expected = [
        [0, 1, 0, 0, 0, 0],
        [1, 0, 1, 0, 0, 0],
        [0, 0, 1, 0, 0, 0],
        [0, 0, 0, 1, 0, 0],
        [0, 0, 0, 0, 1, 0],
        [0, 0, 0, 0, 0, 1],
    ];
    for (earlier, row) in commands.iter().zip(expected) {
        for (later, is_undone) in commands.iter().zip(row) {
            assert_eq!(
                earlier.is_undone_by(later),
                is_undone == 1,
                "{earlier:?} then {later:?}"
            );
        }
    }
}
