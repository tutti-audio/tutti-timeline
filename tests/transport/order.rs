//! A command takes effect no earlier than the frame given with any command before it. At 120 BPM
//! and 48 kHz a beat is 24 000 frames.

use crate::common::*;
use tutti_timeline::{
    At, Command, CommandId, CommandResult, Machine, PlayState, Playback, StopMode, Transport,
};
use tutti_units::Frame;

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn still() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn pause(at: At) -> Command {
    Command::Stop {
        at,
        mode: StopMode::Pause,
    }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn give(machine: &mut Machine, command: Command, from: u64) -> CommandId {
    machine.command(command, frame(from)).unwrap().id
}

fn state(transport: &Transport, at: u64) -> PlayState {
    transport.at(frame(at)).position_at(frame(at)).state
}

/// Advances to `now`, and returns the commands that ended, each with the frame it took effect on.
fn ends(machine: &mut Machine, now: u64) -> Vec<(CommandId, Option<Frame>)> {
    machine.advance(frame(now));
    let frame_of = |result| match result {
        CommandResult::Applied { frame } => Some(frame),
        CommandResult::Cancelled => None,
    };
    let ended = machine.finished().iter();
    ended.map(|end| (end.id, frame_of(end.result))).collect()
}

#[test]
fn a_play_given_with_an_earlier_frame_does_not_overtake_a_pause() {
    let mut machine = rolling();
    let stop = give(&mut machine, pause(At::NextBlock), 5_000);
    let start = give(&mut machine, play(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(stop), Some(frame(5_000)));
    assert_eq!(machine.command_frame(start), Some(frame(5_000)));
    assert_eq!(state(machine.transport(), 2_000), PlayState::Playing);
    assert_eq!(state(machine.transport(), 5_000), PlayState::Playing);
    machine.advance(frame(5_000));
    assert_eq!(state(machine.transport(), 5_000), PlayState::Playing);
}

/// The frame given with a command is the earliest it can take effect on, not the one it waits
/// for.
#[test]
fn a_command_that_waits_for_a_bar_holds_back_no_later_one() {
    let mut machine = still();
    let start = give(&mut machine, play(At::NextBar), 1_000);
    let stop = give(&mut machine, pause(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(stop), Some(frame(2_000)));
    assert_eq!(
        ends(&mut machine, 2_000),
        [(stop, Some(frame(2_000))), (start, None)]
    );

    let mut machine = rolling();
    let later = give(&mut machine, seek(8.0, At::NextBar), 1_000);
    let stop = give(&mut machine, pause(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(stop), Some(frame(2_000)));
    assert_eq!(machine.command_frame(later), Some(frame(96_000)));
}

#[test]
fn a_command_that_waits_for_a_beat_never_reached_holds_back_no_later_one() {
    let mut machine = still();
    let never = give(&mut machine, pause(At::Beat(beat(900.0))), 1_000);
    let start = give(&mut machine, play(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(start), Some(frame(2_000)));
    assert_eq!(ends(&mut machine, 2_000), [(start, Some(frame(2_000)))]);
    let stop = give(&mut machine, pause(At::NextBlock), 3_000);
    assert_eq!(ends(&mut machine, 3_000), [(stop, Some(frame(3_000)))]);
    assert!(machine.is_waiting(never));
}

#[test]
fn a_cancelled_command_still_counts() {
    let mut machine = rolling();
    let first = give(&mut machine, seek(8.0, At::NextBlock), 5_000);
    let cancelled = machine.cancel_if(frame(0), |id, _| id == first);
    assert_eq!(cancelled.commands.len(), 1);
    let next = give(&mut machine, pause(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(next), Some(frame(5_000)));
}

#[test]
fn a_refused_command_does_not_count() {
    let mut machine = still();
    let refused = machine.command(play(At::Beat(beat(1.0))), frame(5_000));
    assert!(refused.is_err());
    let start = give(&mut machine, play(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(start), Some(frame(2_000)));
}

#[test]
fn the_order_stays_after_an_advance() {
    let mut machine = rolling();
    let stop = give(&mut machine, pause(At::NextBlock), 5_000);
    machine.advance(frame(3_000));
    let start = give(&mut machine, play(At::NextBlock), 0);
    assert_eq!(
        ends(&mut machine, 5_000),
        [(stop, Some(frame(5_000))), (start, Some(frame(5_000)))]
    );
}

#[test]
fn a_command_given_after_a_postpone_comes_no_earlier() {
    let mut machine = rolling();
    let stop = give(&mut machine, pause(At::NextBlock), 1_000);
    machine.postpone(frame(1_000), frame(6_000));
    let start = give(&mut machine, play(At::NextBlock), 2_000);
    assert_eq!(machine.command_frame(stop), Some(frame(6_000)));
    assert_eq!(machine.command_frame(start), Some(frame(6_000)));
}

/// What a postpone leaves in place, readers may have computed: it does not move.
#[test]
fn a_postpone_moves_nothing_computed() {
    let mut machine = rolling();
    let moved = give(&mut machine, seek(8.0, At::Frame(frame(4_000))), 100);
    let left = give(&mut machine, pause(At::NextBlock), 100);
    machine.postpone(frame(500), frame(6_000));
    assert_eq!(machine.command_frame(left), Some(frame(100)));
    assert_eq!(machine.command_frame(moved), Some(frame(6_000)));
}

/// The play lands on the frame of the stop that waits, after it, so the stop cannot undo it.
#[test]
fn what_is_taken_back_counts_the_frame_the_command_gets() {
    let mut machine = rolling();
    let stop = give(&mut machine, pause(At::NextBlock), 5_000);
    let command = play(At::NextBlock);
    let taken = machine.cancel_undoing_if(&command, frame(2_000), |_, _| true);
    assert!(taken.commands.is_empty());
    let start = give(&mut machine, command, 2_000);
    assert_eq!(
        ends(&mut machine, 5_000),
        [(stop, Some(frame(5_000))), (start, Some(frame(5_000)))]
    );
}

/// A frame that is named, and passed by the time the command can land, is the first it can.
#[test]
fn a_command_for_a_frame_before_the_one_it_gets_takes_back_at_once() {
    let mut machine = rolling();
    let waiting = give(&mut machine, seek(8.0, At::Frame(frame(6_000))), 5_000);
    let command = seek(4.0, At::Frame(frame(3_000)));
    let taken = machine.cancel_undoing_if(&command, frame(2_000), |_, _| true);
    let ids: Vec<_> = taken.commands.iter().map(|c| c.id).collect();
    assert_eq!(ids, [waiting]);
}

/// Taking back asks what readers have computed, which a later command's frame does not change.
#[test]
fn a_command_no_reader_has_computed_can_still_be_cancelled() {
    let mut machine = rolling();
    let first = give(&mut machine, pause(At::NextBlock), 1_000);
    give(&mut machine, seek(8.0, At::NextBlock), 5_000);
    let cancelled = machine.cancel_if(frame(500), |id, _| id == first);
    assert_eq!(cancelled.commands.len(), 1);
}

/// What a command is in the model: it waits for the next block, or for a frame.
#[derive(Clone, Copy)]
struct Modelled {
    id: CommandId,
    /// Whether it plays; a stop if not.
    plays: bool,
    at: Option<u64>,
    from: u64,
}

impl Modelled {
    fn due(&self) -> u64 {
        self.at.map_or(self.from, |at| at.max(self.from))
    }
}

/// Whether `command` is a play that a stop given after it cancels, by taking effect first.
fn is_cancelled_by_a_stop(command: &Modelled, waiting: &[Modelled]) -> bool {
    let after = waiting.iter().skip_while(|c| c.id != command.id).skip(1);
    command.plays && after.clone().any(|c| !c.plays && c.due() < command.due())
}

/// Plays and stops, for the next block or a frame, given with frames that go up and down, among
/// advances, postpones and cancelling: the commands end as a plain list says.
#[test]
fn random_commands_end_in_the_order_a_list_gives() {
    for seed in 1..3_000_u64 {
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = move |limit: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % limit
        };
        let mut machine = still();
        let mut waiting: Vec<Modelled> = Vec::new();
        let (mut now, mut floor) = (0, 0);
        for step in 0..30 {
            match below(6) {
                0..=2 => {
                    let plays = below(2) == 0;
                    let at = (below(3) == 0).then(|| now + below(2_000));
                    let from = now + below(1_000);
                    let time = at.map_or(At::NextBlock, |at| At::Frame(frame(at)));
                    let command = if plays { play(time) } else { pause(time) };
                    floor = floor.max(from).max(now);
                    let id = give(&mut machine, command, from);
                    waiting.push(Modelled {
                        id,
                        plays,
                        at,
                        from: floor,
                    });
                }
                3 => {
                    let computed = now + below(600);
                    let to = computed + below(900);
                    machine.postpone(frame(computed), frame(to));
                    floor = floor.max(to);
                    // A play that a stop cancels before `computed` does not move.
                    let moves: Vec<bool> = waiting
                        .iter()
                        .map(|c| {
                            let mut after = waiting.iter().skip_while(|o| o.id != c.id).skip(1);
                            let is_gone = c.plays && after.any(|o| !o.plays && o.due() < computed);
                            c.due() >= computed && !is_gone
                        })
                        .collect();
                    for (command, _) in waiting.iter_mut().zip(moves).filter(|(_, moves)| *moves) {
                        command.from = command.from.max(to);
                    }
                }
                4 if !waiting.is_empty() => {
                    let taken = waiting[below(waiting.len() as u64) as usize];
                    let cancelled = machine.cancel_if(frame(now), |id, _| id == taken.id);
                    // One due before the frame advanced to is gone already.
                    assert_eq!(cancelled.commands.len(), 1, "seed {seed}, step {step}");
                    waiting.retain(|command| command.id != taken.id);
                }
                _ => {
                    now += 1 + below(800);
                    let mut expected = Vec::new();
                    while let Some(due) = waiting.iter().map(Modelled::due).min()
                        && due <= now
                    {
                        let due_now: Vec<_> = waiting.iter().filter(|c| c.due() == due).collect();
                        let mut cancelled = Vec::new();
                        for command in &due_now {
                            if cancelled.contains(&command.id) {
                                continue;
                            }
                            expected.push((command.id, Some(frame(due))));
                            // A stop cancels the plays given before it that still wait.
                            if !command.plays {
                                let older = waiting.iter().take_while(|c| c.id != command.id);
                                for play in older.filter(|c| c.plays) {
                                    if !expected.iter().any(|(id, _)| *id == play.id) {
                                        expected.push((play.id, None));
                                        cancelled.push(play.id);
                                    }
                                }
                            }
                        }
                        let ended: Vec<_> = expected.iter().map(|(id, _)| *id).collect();
                        waiting.retain(|command| !ended.contains(&command.id));
                    }
                    assert_eq!(
                        ends(&mut machine, now),
                        expected,
                        "seed {seed}, step {step}"
                    );
                }
            }
            for command in &waiting {
                let is_cancelled = is_cancelled_by_a_stop(command, &waiting);
                assert_eq!(
                    machine.command_frame(command.id),
                    (!is_cancelled).then(|| frame(command.due().max(now))),
                    "seed {seed}, step {step}"
                );
            }
        }
    }
}

/// The orders of `commands`.
fn orders(commands: &[Command]) -> Vec<Vec<Command>> {
    if commands.is_empty() {
        return vec![Vec::new()];
    }
    let mut orders = Vec::new();
    for (index, first) in commands.iter().enumerate() {
        let mut rest = commands.to_vec();
        rest.remove(index);
        for mut order in self::orders(&rest) {
            order.insert(0, first.clone());
            orders.push(order);
        }
    }
    orders
}

/// A play, a seek, a loop and a tempo on one frame make one start, whatever order they are given
/// in: the song plays from the seek's beat, which is one jump, and a stop goes back to it.
#[test]
fn the_order_of_a_start_on_one_frame_changes_nothing() {
    let start = frame(5_000);
    let at = At::Frame(start);
    let commands = [
        play(at),
        seek(8.0, at),
        Command::Loop {
            region: Some(region(6.0, 12.0)),
            at,
        },
        Command::Tempo {
            map: tempo(90.0),
            at,
        },
    ];
    for order in orders(&commands) {
        let mut machine = still();
        for command in &order {
            give(&mut machine, command.clone(), 0);
        }
        machine.advance(start);
        let song = machine.transport();
        let from_seek = Playback::Playing {
            since: start,
            from: beat(8.0),
        };
        assert_eq!(song.playback(), from_seek, "{order:?}");
        assert_eq!(song.roll_frame(), Some(start), "{order:?}");
        let jumped = song.jumps_between(start, frame(5_001));
        assert_eq!(jumped.frames(), [start], "{order:?}");
        let mode = StopMode::ReturnToStart;
        let stop = Command::Stop {
            at: At::NextBlock,
            mode,
        };
        give(&mut machine, stop, 9_000);
        machine.advance(frame(9_000));
        let back = Playback::Stopped { beat: beat(8.0) };
        assert_eq!(machine.transport().playback(), back, "{order:?}");
    }
}

/// A seek on a later frame leaves the beat a stop goes back to: the song has played from it.
#[test]
fn a_seek_after_the_start_does_not_move_the_start() {
    let mut machine = still();
    give(&mut machine, seek(2.0, At::NextBlock), 0);
    give(&mut machine, play(At::NextBlock), 0);
    give(&mut machine, seek(8.0, At::Frame(frame(1))), 0);
    let mode = StopMode::ReturnToStart;
    let at = At::Frame(frame(9_000));
    give(&mut machine, Command::Stop { at, mode }, 0);
    machine.advance(frame(9_000));
    let back = Playback::Stopped { beat: beat(2.0) };
    assert_eq!(machine.transport().playback(), back);
}
