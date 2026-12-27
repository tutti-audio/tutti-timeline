//! Checking a command before it is given, and cancelling those that wait. At 120 BPM and 48 kHz
//! a beat is 24 000 frames.

use std::collections::HashMap;

use crate::common::*;
use tutti_timeline::{
    At, Cancelled, Command, CommandError, CommandId, CommandResult, Machine, StopMode, Transport,
};
use tutti_units::Frame;

fn on(at: u64) -> At {
    At::Frame(frame(at))
}

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn change(value: f64, at: At) -> Command {
    Command::Tempo {
        map: tempo(value),
        at,
    }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn give(machine: &mut Machine, command: Command) -> CommandId {
    machine.command(command, frame(0)).unwrap().id
}

fn ids(cancelled: &Cancelled<'_>) -> Vec<CommandId> {
    cancelled.commands.iter().map(|c| c.id).collect()
}

#[test]
fn the_chosen_commands_are_given_back_and_never_end() {
    let mut machine = rolling();
    let first = give(&mut machine, change(90.0, on(1_000)));
    let second = give(&mut machine, seek(8.0, on(2_000)));
    let third = give(&mut machine, change(60.0, on(3_000)));
    let cancelled = machine.cancel_if(frame(0), |_, c| matches!(c, Command::Tempo { .. }));
    assert_eq!(ids(&cancelled), [first, third]);
    assert_eq!(cancelled.commands[0].command, change(90.0, on(1_000)));
    let snapshot = cancelled.transport.expect("the snapshot changed").clone();
    assert_eq!(snapshot.at(frame(3_000)).tempo_map(), &tempo(120.0));
    assert_eq!(
        (machine.pending(), machine.deadline()),
        (1, Some(frame(2_000)))
    );
    machine.advance(frame(10_000));
    let ended: Vec<_> = machine.finished().iter().map(|end| end.id).collect();
    assert_eq!(ended, [second]);
    assert_eq!(machine.late_commands(), 0);
}

#[test]
fn cancelling_nothing_changes_nothing() {
    let mut machine = rolling();
    give(&mut machine, change(90.0, on(1_000)));
    let before = machine.transport().clone();
    let cancelled = machine.cancel_if(frame(0), |_, _| false);
    assert!(cancelled.commands.is_empty() && cancelled.transport.is_none());
    assert_eq!(machine.transport(), &before);
    assert_eq!(machine.pending(), 1);
}

/// A command a reader may already have rendered is not asked about, though `advance` has not
/// passed it.
#[test]
fn a_command_due_before_from_stays() {
    let mut machine = rolling();
    give(&mut machine, change(90.0, on(1_000)));
    let later = give(&mut machine, change(60.0, on(5_000)));
    let mut asked = Vec::new();
    let cancelled = machine.cancel_if(frame(1_001), |id, _| {
        asked.push(id);
        true
    });
    assert_eq!(ids(&cancelled), [later]);
    assert_eq!(asked, [later]);
    assert_eq!(machine.pending(), 1);
    // On its own frame nothing has rendered it, so it can still go.
    let cancelled = machine.cancel_if(frame(1_000), |_, _| true);
    assert_eq!(cancelled.commands.len(), 1);
}

/// A play that a stop will cancel before `from` is past cancelling as the stop is, though the play's
/// own time is later.
#[test]
fn a_play_that_a_stop_before_from_cancels_stays() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let play = give(&mut machine, Command::Play { at: on(5_000) });
    let stop = Command::Stop {
        at: on(1_000),
        mode: StopMode::Pause,
    };
    give(&mut machine, stop);
    let cancelled = machine.cancel_if(frame(2_000), |_, _| true);
    assert!(cancelled.commands.is_empty());
    machine.advance(frame(2_000));
    assert!(
        machine
            .finished()
            .iter()
            .any(|end| end.id == play && end.result == CommandResult::Cancelled)
    );
}

/// What ended in the last `advance` is still there after a cancel, and takes none of the room
/// the cancel needs to look ahead.
#[test]
fn a_cancel_keeps_what_has_finished() {
    let mut machine = rolling();
    for n in 0..Machine::CAPACITY as u64 {
        give(&mut machine, seek(1.0, on(100 + n)));
    }
    machine.advance(frame(1_000));
    let ended = machine.finished().to_vec();
    assert_eq!(ended.len(), Machine::CAPACITY);
    give(&mut machine, seek(2.0, on(2_000)));
    give(&mut machine, seek(3.0, on(9_000)));
    let cancelled = machine.cancel_if(frame(5_000), |_, _| true);
    assert_eq!(cancelled.commands.len(), 1);
    assert_eq!(machine.finished(), ended);
}

/// With a slower tempo cancelled, the frame of a beat after it moves.
#[test]
fn a_beat_command_moves_when_a_tempo_change_before_it_is_cancelled() {
    let mut machine = rolling();
    let slower = give(&mut machine, change(60.0, on(1_000)));
    give(&mut machine, seek(8.0, At::Beat(beat(1.0))));
    machine.advance(frame(500));
    assert_eq!(machine.deadline(), Some(frame(1_000)));
    let cancelled = machine.cancel_if(frame(1_000), |id, _| id == slower);
    assert_eq!(cancelled.commands.len(), 1);
    assert_eq!(machine.deadline(), Some(frame(24_000)));
}

#[test]
fn a_panic_in_the_predicate_cancels_nothing() {
    let mut machine = rolling();
    give(&mut machine, change(90.0, on(1_000)));
    give(&mut machine, change(60.0, on(2_000)));
    let before = machine.transport().clone();
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut asked = 0;
        let _ = machine.cancel_if(frame(0), |_, _| {
            asked += 1;
            assert!(asked < 2, "the second");
            true
        });
    }));
    assert!(panicked.is_err());
    assert_eq!(machine.pending(), 2);
    assert_eq!(machine.transport(), &before);
}

#[test]
fn a_full_queue_is_not_checked_for() {
    let mut machine = rolling();
    for n in 0..Machine::CAPACITY as u64 {
        give(&mut machine, seek(1.0, on(1_000 + n)));
    }
    let command = seek(2.0, At::NextBlock);
    assert_eq!(machine.check(&command), Ok(()));
    assert_eq!(
        machine.command(command.clone(), frame(0)).unwrap_err(),
        CommandError::Full(command)
    );
}

/// Each move queued in `transport`: its frame, the beat it goes to and its count.
fn moves(transport: &Transport) -> Vec<(u64, f64, u64)> {
    let mut before = transport;
    let mut moves = Vec::new();
    while let Some((on, after)) = before.next_change() {
        if after.locates() != before.locates() {
            let beat = after.position_at(on).beat.get();
            moves.push((on.get(), beat, after.locates().get()));
        }
        before = after;
    }
    moves
}

#[test]
fn a_move_that_another_comes_before_takes_a_new_count() {
    let mut machine = rolling();
    give(&mut machine, seek(16.0, on(9_000)));
    assert_eq!(moves(machine.transport()), [(9_000, 16.0, 1)]);
    give(&mut machine, seek(8.0, on(4_000)));
    assert_eq!(
        moves(machine.transport()),
        [(4_000, 8.0, 2), (9_000, 16.0, 3)]
    );
    machine.advance(frame(4_000));
    assert_eq!(machine.transport().locates().get(), 2);
    assert_eq!(moves(machine.transport()), [(9_000, 16.0, 3)]);
    machine.advance(frame(9_000));
    assert_eq!(machine.transport().locates().get(), 3);
}

#[test]
fn the_count_of_a_cancelled_move_is_not_shown_again() {
    let mut machine = rolling();
    let first = give(&mut machine, seek(16.0, on(9_000)));
    give(&mut machine, change(90.0, on(1_000)));
    assert_eq!(moves(machine.transport())[0].2, 1, "the same move");
    let cancelled = machine.cancel_if(frame(0), |id, _| id == first);
    assert_eq!(cancelled.commands.len(), 1);
    give(&mut machine, seek(8.0, on(9_000)));
    assert_eq!(moves(machine.transport()), [(9_000, 8.0, 2)]);
}

/// A clip prepares for a place in the song, not for a frame.
#[test]
fn a_move_whose_frame_changes_with_the_tempo_keeps_its_count() {
    let mut machine = rolling();
    machine
        .command(seek(16.0, At::NextBar), frame(100))
        .unwrap();
    assert_eq!(moves(machine.transport()), [(96_000, 16.0, 1)]);
    machine
        .command(change(121.0, on(1_000)), frame(100))
        .unwrap();
    let [(on, beat, count)] = moves(machine.transport())[..] else {
        panic!("one move");
    };
    assert!(on < 96_000, "{on}");
    assert_eq!((beat, count), (16.0, 1));
}

/// The same command on the same frame, but to another beat, is another move.
#[test]
fn a_move_that_goes_to_another_beat_takes_a_new_count() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let first = give(&mut machine, seek(4.0, on(1_000)));
    give(&mut machine, Command::Play { at: on(2_000) });
    let back = Command::Stop {
        at: on(9_000),
        mode: StopMode::ReturnToStart,
    };
    give(&mut machine, back);
    assert_eq!(moves(machine.transport())[1], (9_000, 4.0, 2));
    // Without the seek, playing starts on beat 0, and the stop goes back there.
    let cancelled = machine.cancel_if(frame(0), |id, _| id == first);
    assert_eq!(cancelled.commands.len(), 1);
    assert_eq!(moves(machine.transport()), [(9_000, 0.0, 3)]);
}

#[test]
fn a_machine_made_from_a_transport_that_has_moved_counts_on() {
    let mut old = rolling();
    give(&mut old, seek(8.0, on(100)));
    old.advance(frame(100));
    let mut machine = Machine::new(old.transport().clone());
    machine.command(seek(16.0, on(9_000)), frame(200)).unwrap();
    assert_eq!(moves(machine.transport()), [(9_000, 16.0, 2)]);
}

/// The next of a fixed series of numbers below `bound`.
struct Numbers(u64, u32);

impl Numbers {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }

    fn command(&mut self, now: u64) -> Command {
        let at = match self.below(6) {
            // Some frames have passed.
            5 => on(now.saturating_sub(self.below(10_000))),
            0 => on(now + self.below(60_000)),
            1 => At::Beat(beat(self.below(24) as f64 * 0.5)),
            2 => At::NextGrid(length(1.0)),
            3 => At::NextBar,
            _ => At::NextBlock,
        };
        match self.below(6) {
            0 => Command::Play { at },
            1 => Command::Stop {
                at,
                mode: [StopMode::Stop, StopMode::Pause, StopMode::ReturnToStart]
                    [self.below(3) as usize],
            },
            // A beat of its own, so that a move to it names its command.
            2 => {
                self.1 += 1;
                seek(self.below(16) as f64 + f64::from(self.1) / 65_536.0, at)
            }
            3 => Command::Loop {
                // The last of these is shorter than a block at the faster tempos.
                region: [None, Some(region(0.0, 4.0)), Some(region(1.0, 1.003))]
                    [self.below(3) as usize],
                at,
            },
            4 => change([60.0, 120.0, 240.0, 999.0][self.below(4) as usize], at),
            _ => Command::Meter {
                map: meter(&[(0.0, 3 + self.below(3) as u32, 4)]),
                at,
            },
        }
    }
}

#[test]
fn check_and_command_agree() {
    let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15, 0);
    let mut refused = 0;
    for _ in 0..200 {
        let mut machine = rolling();
        for _ in 0..30 {
            let command = numbers.command(0);
            let checked = machine.check(&command);
            match machine.command(command, frame(0)) {
                Ok(_) | Err(CommandError::Full(_)) => assert_eq!(checked, Ok(())),
                Err(error) => {
                    refused += 1;
                    assert_eq!(checked, Err(error));
                }
            }
        }
    }
    assert!(refused > 100, "{refused}");
}

enum Step {
    Give(Command, u64),
    Advance(u64),
}

/// How the commands given by `given` ended in `machine`'s last `advance`, each named by the step
/// it was given in.
fn ends(machine: &Machine, given: &[(CommandId, usize)]) -> Vec<(usize, CommandResult)> {
    let step = |id| given.iter().find(|(given, _)| *given == id).unwrap().1;
    machine
        .finished()
        .iter()
        .map(|end| (step(end.id), end.result))
        .collect()
}

/// A machine that got `steps`, but not the commands at `left_out`, and the steps its commands
/// were given in.
fn replay(
    start: &Machine,
    steps: &[Step],
    left_out: &[usize],
) -> (Machine, Vec<(CommandId, usize)>) {
    let mut machine = start.clone();
    let mut given = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        match step {
            Step::Give(command, from) if !left_out.contains(&index) => {
                let queued = machine.command(command.clone(), frame(*from)).unwrap();
                given.push((queued.id, index));
            }
            Step::Give(..) => {}
            Step::Advance(now) => {
                machine.advance(frame(*now));
            }
        }
    }
    (machine, given)
}

/// All that `transport` and its queued changes say, but the counts of locates.
fn without_locates(transport: &Transport) -> Vec<String> {
    let mut at = Some((Frame::ZERO, transport));
    let mut said = Vec::new();
    while let Some((on, now)) = at {
        said.push(format!(
            "{on:?} {:?} {:?} {:?} {:?} {:?} {} {:?}",
            now.playback(),
            now.position_at(on),
            now.loop_region(),
            now.tempo_map(),
            now.meter_map(),
            now.change_count(),
            now.roll_frame(),
        ));
        at = now.next_change();
    }
    said
}

/// After any cancels, the machine is as one that never got the cancelled commands, but for the
/// counts of locates, and every frame before `from` reads as it did. One count is only ever
/// shown for one beat, which for a seek is one command, and the queued counts only grow.
#[test]
fn a_cancelled_command_leaves_no_trace() {
    let mut numbers = Numbers(0x2545_f491_4f6c_dd1d, 0);
    let (mut gone, mut ended) = (0, 0);
    for case in 0..300 {
        let start = if case % 2 == 0 {
            rolling()
        } else {
            Machine::new(stopped(tempo(120.0)))
        };
        let mut machine = start.clone();
        let (mut steps, mut left_out) = (Vec::new(), Vec::new());
        let mut given: Vec<(CommandId, usize)> = Vec::new();
        let (mut now, mut from) = (0, 0);
        let mut counted: HashMap<u64, f64> = HashMap::new();
        for _ in 0..40 {
            match numbers.below(6) {
                0 => {
                    now = from.max(now + numbers.below(30_000));
                    from = now;
                    machine.advance(frame(now));
                    steps.push(Step::Advance(now));
                }
                1 => {
                    from += numbers.below(5_000);
                    let pick = numbers.below(3);
                    let before = machine.transport().clone();
                    let cancelled = machine.cancel_if(frame(from), |id, _| {
                        let place = given.iter().position(|(given, _)| *given == id);
                        place.is_some_and(|place| (place as u64 + pick).is_multiple_of(2))
                    });
                    for command in &cancelled.commands {
                        let found = given.iter().find(|(id, _)| *id == command.id);
                        left_out.push(found.unwrap().1);
                        gone += 1;
                    }
                    for read in (now..from).step_by(499).chain(from.checked_sub(1)) {
                        if read < now {
                            continue;
                        }
                        let read = frame(read);
                        let after = machine.transport().at(read);
                        let before = before.at(read);
                        assert_eq!(
                            (after.position_at(read), after.locates()),
                            (before.position_at(read), before.locates()),
                            "case {case}"
                        );
                    }
                }
                _ => {
                    let command = numbers.command(from);
                    if let Ok(queued) = machine.command(command.clone(), frame(from)) {
                        given.push((queued.id, steps.len()));
                        steps.push(Step::Give(command, from));
                    }
                }
            }
            let (other, others) = replay(&start, &steps, &left_out);
            assert_eq!(
                without_locates(machine.transport()),
                without_locates(other.transport()),
                "case {case}"
            );
            let mut last = machine.transport().locates().get();
            for (_, beat, count) in moves(machine.transport()) {
                assert!(count > last, "case {case}: {count} after {last}");
                last = count;
                let first = *counted.entry(count).or_insert(beat);
                assert_eq!(first, beat, "case {case}: count {count}");
            }
            assert_eq!(machine.deadline(), other.deadline(), "case {case}");
            assert_eq!(machine.pending(), other.pending(), "case {case}");
            assert_eq!(
                machine.late_commands(),
                other.late_commands(),
                "case {case}"
            );
            let finished = ends(&machine, &given);
            ended += finished.len();
            assert_eq!(finished, ends(&other, &others), "case {case}");
        }
    }
    assert!(gone > 1_000 && ended > 1_000, "{gone} {ended}");
}
