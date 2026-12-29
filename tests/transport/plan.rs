//! What a machine keeps of its plan: the frames it works out do not depend on how it is driven,
//! a move keeps its id, and what a command did is kept as long as the history.

use crate::common::*;
use crate::random::Random;
use core::ops::Range;
use tutti_timeline::{
    At, Command, CommandId, CommandResult, LocateId, Machine, PlayState, StopMode, Transport,
};
use tutti_units::{Frame, Samples};

const SONGS: u64 = 700;

type Told = Option<(Frame, CommandResult, Transport)>;

fn told(machine: &Machine, ids: &[CommandId]) -> Vec<Told> {
    ids.iter()
        .map(|id| {
            let step = machine.command_step(*id)?;
            Some((step.frame, step.result, step.transport.clone()))
        })
        .collect()
}

/// A machine with a few random commands given and advanced among, the frame it is at, and the
/// numbers of the commands.
fn song(random: &mut Random) -> (Machine, u64, Vec<CommandId>) {
    let mut machine = random.machine();
    let mut now = 0;
    let mut ids = Vec::new();
    for _ in 0..random.below(8) {
        now += random.below(300);
        if random.below(2) == 0 {
            machine.advance(Frame::new(now));
        }
        let queued = machine.command(random.command(now), Frame::new(now));
        ids.extend(queued.map(|queued| queued.id));
    }
    (machine, now, ids)
}

#[test]
fn how_often_a_machine_is_advanced_changes_nothing() {
    let mut ended = 0;
    for seed in 0..SONGS {
        let mut random = Random::new(seed);
        let mut often = random.machine();
        let mut once = often.clone();
        let mut ids = Vec::new();
        let (mut ends_often, mut ends_once) = (Vec::new(), Vec::new());
        let mut now = 0;
        for _ in 0..8 {
            let command = random.command(now);
            let queued = often.command(command.clone(), Frame::new(now));
            let id = queued.map(|queued| queued.id).ok();
            let other = once.command(command, Frame::new(now));
            assert_eq!(other.map(|queued| queued.id).ok(), id, "seed {seed}");
            ids.extend(id);

            let next = now + random.below(900);
            while now < next {
                now = next.min(now + 1 + random.below(60));
                often.advance(Frame::new(now));
                ends_often.extend_from_slice(often.finished());
            }
            often.advance(Frame::new(now));
            ends_often.extend_from_slice(often.finished());
            once.advance(Frame::new(now));
            ends_once.extend_from_slice(once.finished());

            assert_eq!(often.transport(), once.transport(), "seed {seed}");
            assert_eq!(told(&often, &ids), told(&once, &ids), "seed {seed}");
            assert_eq!(ends_often, ends_once, "seed {seed}");
            assert_eq!(often.late_commands(), once.late_commands(), "seed {seed}");
        }
        ended += ends_once.len();
    }
    assert!(ended > 2_000, "{ended}");
}

#[test]
fn a_command_given_and_cancelled_at_once_leaves_the_snapshot_as_it_was() {
    let mut changed = 0;
    for seed in 0..SONGS * 4 {
        let mut random = Random::new(seed);
        let (mut machine, now, ids) = song(&mut random);
        let before = machine.transport().clone();
        let told_before = told(&machine, &ids);
        let command = random.command(now);
        let Ok(queued) = machine.command(command, Frame::new(now)) else {
            continue;
        };
        let id = queued.id;
        changed += u32::from(queued.transport.is_some());
        let _ = machine.cancel_if(Frame::ZERO, |waiting, _| waiting == id);
        assert!(!machine.is_waiting(id), "seed {seed}");
        assert_eq!(machine.transport(), &before, "seed {seed}");
        assert_eq!(told(&machine, &ids), told_before, "seed {seed}");
    }
    assert!(changed > 1_000, "{changed}");
}

#[test]
fn a_seek_that_nobody_touches_keeps_its_id() {
    let mut touched = 0;
    for seed in 0..SONGS {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let seek = Command::Seek {
            to: beat(7.25),
            at: At::Frame(frame(2_000 + random.below(2_000))),
        };
        let seek = machine.command(seek, Frame::ZERO).unwrap().id;
        let id_of = |machine: &Machine| machine.command_step(seek).unwrap().transport.locate_id();
        machine.set_history_length(Samples::new(100_000));
        let id = id_of(&machine);
        let mut others = Vec::new();
        let mut now = 0;
        for call in 0..30 {
            match random.below(6) {
                0 => {
                    now += random.below(400);
                    machine.advance(Frame::new(now));
                }
                1 if !others.is_empty() => {
                    let taken = others[random.below(others.len() as u64) as usize];
                    let _ = machine.cancel_if(Frame::new(now), |id, _| id == taken);
                }
                2 => {
                    let computed = now + random.below(400);
                    let to = computed + random.below(400);
                    machine.postpone(Frame::new(computed), Frame::new(to));
                }
                _ => {
                    let queued = machine.command(random.command(now), Frame::new(now));
                    others.extend(queued.map(|queued| queued.id));
                    touched += u32::from(machine.is_waiting(seek));
                }
            }
            assert_eq!(id_of(&machine), id, "seed {seed}, call {call}");
        }
    }
    assert!(touched > 2_000, "{touched}");
}

#[test]
fn a_postpone_moves_nothing_before_the_frame_computed() {
    let (mut stayed, mut moved) = (0, 0);
    for seed in 0..SONGS * 4 {
        let mut random = Random::new(seed);
        let (mut machine, now, ids) = song(&mut random);
        let computed = now + random.below(900);
        // At times to a frame before the cut.
        let to = (computed + random.below(900)).saturating_sub(random.below(300));
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| machine.is_waiting(*id))
            .collect();
        let before = told(&machine, &ids);
        let read = |transport: &Transport, frames: Range<u64>| -> Vec<_> {
            let on = |frame| {
                let frame = Frame::new(frame);
                transport.at(frame).position_at(frame)
            };
            frames.map(on).collect()
        };
        let kept = read(machine.transport(), now..computed);
        machine.postpone(Frame::new(computed), Frame::new(to));
        assert_eq!(
            read(machine.transport(), now..computed),
            kept,
            "seed {seed}"
        );
        for (before, after) in before.into_iter().zip(told(&machine, &ids)) {
            match before {
                Some((on, ..)) if on.get() < computed => {
                    stayed += 1;
                    let after = after.map(|(on, result, _)| (on, result));
                    assert_eq!(
                        after,
                        before.map(|(on, result, _)| (on, result)),
                        "seed {seed}"
                    );
                }
                _ => {
                    if let Some((on, ..)) = after {
                        moved += 1;
                        assert!(on.get() >= to, "seed {seed}: {on:?} before {to}");
                    }
                }
            }
        }
    }
    assert!(stayed > 1_000 && moved > 1_000, "{stayed} {moved}");
}

/// The stop returns to where play began, which the seek in front of it decides.
#[test]
fn a_move_to_another_beat_has_another_id_and_the_old_one_back_at_the_old_beat() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let seek = |machine: &mut Machine| {
        let seek = Command::Seek {
            to: beat(4.0),
            at: At::Frame(frame(1_000)),
        };
        machine.command(seek, Frame::ZERO).unwrap().id
    };
    let first = seek(&mut machine);
    let play = Command::Play {
        at: At::Frame(frame(2_000)),
    };
    machine.command(play, Frame::ZERO).unwrap();
    let back = Command::Stop {
        at: At::Frame(frame(9_000)),
        mode: StopMode::ReturnToStart,
    };
    let back = machine.command(back, Frame::ZERO).unwrap().id;
    let id_of = |machine: &Machine, command| -> LocateId {
        let step = machine.command_step(command).unwrap();
        step.transport.locate_id()
    };
    let (of_seek, to_four) = (id_of(&machine, first), id_of(&machine, back));

    let _ = machine.cancel_if(Frame::ZERO, |id, _| id == first);
    let to_zero = id_of(&machine, back);
    assert_ne!(to_zero, to_four);
    assert_ne!(to_zero, of_seek);

    let second = seek(&mut machine);
    // Given after the play, on a frame before it: it moves the song before play begins.
    assert_eq!(id_of(&machine, back), to_four);
    let again = id_of(&machine, second);
    assert!(again != of_seek && again != to_four && again != to_zero);
    machine.advance(frame(9_000));
    assert_eq!(machine.transport().locate_id(), to_four);
}

#[test]
fn what_a_command_did_is_kept_as_long_as_the_history() {
    let at = |on| At::Frame(frame(on));
    let give = |machine: &mut Machine, command| machine.command(command, Frame::ZERO).unwrap().id;
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let play = give(&mut machine, Command::Play { at: at(5_000) });
    let stop = give(
        &mut machine,
        Command::Stop {
            at: at(1_000),
            mode: StopMode::Pause,
        },
    );
    let never = give(
        &mut machine,
        Command::Seek {
            to: beat(1.0),
            at: At::Beat(beat(1.0)),
        },
    );
    let told = |machine: &Machine, id| {
        let step = machine.command_step(id)?;
        Some((step.frame.get(), step.result))
    };
    let applied = |on| CommandResult::Applied { frame: frame(on) };
    assert_eq!(told(&machine, never), None, "waits without a frame");

    // Without a history, what the last advance ended.
    machine.advance(frame(3_000));
    assert_eq!(told(&machine, stop), Some((1_000, applied(1_000))));
    assert_eq!(
        told(&machine, play),
        Some((1_000, CommandResult::Cancelled))
    );
    machine.advance(frame(3_000));
    assert_eq!(told(&machine, stop), None);
    assert_eq!(told(&machine, play), None);
    machine.set_history_length(Samples::new(10_000));

    let seek = give(
        &mut machine,
        Command::Seek {
            to: beat(2.0),
            at: at(4_000),
        },
    );
    machine.advance(frame(4_000));
    machine.advance(frame(14_000));
    assert_eq!(told(&machine, seek), Some((4_000, applied(4_000))));
    let step = machine.command_step(seek).unwrap();
    assert_eq!(step.transport.position_at(frame(4_000)).beat, beat(2.0));
    assert_eq!(
        step.transport.position_at(frame(4_000)).state,
        PlayState::Stopped
    );
    assert_eq!(step.transport.next_change(), None);
    machine.advance(frame(14_001));
    assert_eq!(told(&machine, seek), None);

    let _ = machine.cancel_if(Frame::ZERO, |id, _| id == never);
    assert_eq!(told(&machine, never), None, "taken back");
}

#[test]
fn a_command_gets_no_frame_behind_what_was_advanced_to() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    machine.advance(frame(1_000));
    assert_eq!(machine.earliest_frame(frame(10)), frame(1_000));
    assert_eq!(machine.earliest_frame(frame(2_000)), frame(2_000));
    // A `computed` behind it counts as that frame, on which a command can still wait.
    let play = Command::Play { at: At::NextBlock };
    let play = machine.command(play, frame(10)).unwrap().id;
    assert_eq!(machine.command_frame(play), Some(frame(1_000)));
    machine.postpone(frame(10), frame(3_000));
    assert_eq!(machine.command_frame(play), Some(frame(3_000)));
}
