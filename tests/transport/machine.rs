//! Commands take effect on exact frames, and the position stays continuous but at a jump.

use crate::common::*;
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, CommandError, Jumps, LoopRegion, Machine, PlayState, Playback, StopMode, Transport,
};
use tutti_units::{Beat, Frame};

fn machine() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

/// A machine playing from beat 0 since frame 0.
fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn give(machine: &mut Machine, command: Command, now: u64) {
    machine.command(command, frame(now)).unwrap();
}

/// Gives `command` at `now` and applies it there.
fn apply(machine: &mut Machine, command: Command, now: u64) -> Transport {
    give(machine, command, now);
    machine.advance(frame(now)).expect("a change").clone()
}

fn beat_on(transport: &Transport, at: u64) -> Beat {
    transport.position_at(frame(at)).beat
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn stop(mode: StopMode, at: At) -> Command {
    Command::Stop { at, mode }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn looping(region: Option<LoopRegion>, at: At) -> Command {
    Command::Loop { region, at }
}

fn retempo(map: TempoMap, at: At) -> Command {
    Command::Tempo { map, at }
}

#[test]
fn a_quantized_play_starts_on_the_next_bars_frame() {
    let mut machine = machine();
    assert_eq!(machine.deadline(), None);
    give(&mut machine, play(At::NextGrid(length(4.0))), 1_000);
    assert_eq!(machine.deadline(), Some(frame(96_000)));
    assert_eq!(machine.advance(frame(95_999)), None);
    assert_eq!(machine.deadline(), Some(frame(96_000)));

    let transport = machine.advance(frame(96_000)).unwrap();
    assert_eq!(
        transport.playback(),
        Playback::Playing {
            since: frame(96_000),
            from: Beat::ZERO,
        }
    );
    assert_eq!(beat_on(transport, 120_000), beat(1.0));
    assert_eq!(machine.late_commands(), 0);
    assert_eq!((machine.pending(), machine.deadline()), (0, None));
}

/// A block's end is where the rest of it goes on from: a time on a frame applies there.
#[test]
fn a_frame_and_a_beat_apply_on_their_frames() {
    let mut machine = rolling();
    give(&mut machine, seek(8.0, At::Frame(frame(30_000))), 0);
    give(&mut machine, stop(StopMode::Pause, At::Beat(beat(10.0))), 0);
    assert_eq!(machine.deadline(), Some(frame(30_000)));
    let sought = machine.advance(frame(30_000)).unwrap();
    assert_eq!(beat_on(sought, 30_000), beat(8.0));
    // Beat 10 is two beats on from the seek.
    assert_eq!(machine.deadline(), Some(frame(78_000)));
    let paused = machine.advance(frame(78_000)).unwrap();
    assert_eq!(paused.playback(), Playback::Stopped { beat: beat(10.0) });
    assert_eq!(machine.late_commands(), 0);
}

#[test]
fn each_stop_mode_leaves_the_position_where_it_says() {
    let after = |mode| {
        let mut machine = machine();
        apply(&mut machine, seek(2.0, At::NextBlock), 0);
        apply(&mut machine, play(At::NextBlock), 0);
        let stopped = apply(&mut machine, stop(mode, At::NextBlock), 72_000);
        assert_eq!(stopped.position_at(frame(72_000)).state, PlayState::Stopped);
        (stopped.playback(), stopped.position_at(frame(72_000)).jumps)
    };
    let on = |at| Playback::Stopped { beat: beat(at) };
    // One jump for the seek, and one for each stop that moves.
    assert_eq!(after(StopMode::Pause), (on(5.0), Jumps::new(1)));
    assert_eq!(after(StopMode::Stop), (on(0.0), Jumps::new(2)));
    assert_eq!(after(StopMode::ReturnToStart), (on(2.0), Jumps::new(2)));
}

#[test]
fn a_pause_is_continuous_and_play_goes_on_from_it() {
    let mut machine = rolling();
    let before = machine.transport().clone();
    let paused = apply(&mut machine, stop(StopMode::Pause, At::NextBlock), 36_000);
    assert_eq!(beat_on(&before, 36_000), beat_on(&paused, 36_000));
    let resumed = apply(&mut machine, play(At::NextBlock), 100_000);
    assert_eq!(beat_on(&resumed, 100_000), beat(1.5));
    assert_eq!(beat_on(&resumed, 124_000), beat(2.5));
    assert_eq!(resumed.position_at(frame(124_000)).jumps, Jumps::new(0));
}

#[test]
fn a_seek_is_a_jump_on_its_frame_even_to_where_it_is() {
    let mut machine = rolling();
    let before = machine.transport().position_at(frame(24_000));
    let sought = apply(&mut machine, seek(1.0, At::NextBlock), 24_000);
    let after = sought.position_at(frame(24_000));
    assert_eq!(after.beat, before.beat);
    assert_eq!(after.jumps, Jumps::new(1));
    assert_eq!(
        sought.jumps_between(frame(24_000), frame(24_064)).frames(),
        [frame(24_000)]
    );
    assert_eq!(
        sought.jumps_between(frame(24_001), frame(24_064)).total(),
        0
    );
}

#[test]
fn a_tempo_change_keeps_the_position_on_its_frame() {
    let mut machine = rolling();
    let before = machine.transport().clone();
    let slower = apply(&mut machine, retempo(tempo(60.0), At::NextBlock), 36_000);
    assert_eq!(beat_on(&before, 36_000), beat(1.5));
    assert_eq!(beat_on(&slower, 36_000), beat(1.5));
    // 48 000 frames a beat from here.
    assert_eq!(beat_on(&slower, 84_000), beat(2.5));
    assert_eq!(slower.position_at(frame(84_000)).jumps, Jumps::new(0));
}

/// On a frame that is no whole beat, under ramps on both sides.
#[test]
fn a_change_under_a_ramp_is_continuous() {
    let mut machine = Machine::new(playing(stopped(ramp()), 0, 0.0));
    let before = machine.transport().position_at(frame(77_777));
    let changed = apply(&mut machine, retempo(tempo(97.0), At::NextBlock), 77_777);
    let after = changed.position_at(frame(77_777));
    assert_eq!(after.beat, before.beat);
    let step = changed.position_at(frame(77_778)).beat.get() - after.beat.get();
    assert!((step - 97.0 / 60.0 / 48_000.0).abs() < 1e-9, "{step}");
}

#[test]
fn a_loop_set_while_playing_keeps_the_position_and_wraps_on_its_frame() {
    let mut machine = rolling();
    let looped = apply(
        &mut machine,
        looping(Some(region(1.0, 3.0)), At::NextBlock),
        36_000,
    );
    assert_eq!(beat_on(&looped, 36_000), beat(1.5));
    assert_eq!(beat_on(&looped, 72_000), beat(1.0));
    assert_eq!(looped.position_at(frame(72_000)).jumps, Jumps::new(1));

    // Cleared on the frame of the second wrap: the count and the jump of that frame stay.
    let cleared = apply(&mut machine, looping(None, At::NextBlock), 120_000);
    let position = cleared.position_at(frame(120_000));
    assert_eq!((position.beat, position.jumps), (beat(1.0), Jumps::new(2)));
    assert_eq!(
        cleared
            .jumps_between(frame(120_000), frame(120_001))
            .total(),
        1
    );
    assert_eq!(beat_on(&cleared, 240_000), beat(6.0));
}

#[test]
fn a_beat_in_a_loop_applies_on_the_next_lap_that_reaches_it() {
    let mut machine = rolling();
    apply(
        &mut machine,
        looping(Some(region(0.0, 4.0)), At::NextBlock),
        0,
    );
    give(
        &mut machine,
        stop(StopMode::Pause, At::Beat(beat(1.0))),
        30_000,
    );
    assert_eq!(machine.deadline(), Some(frame(120_000)));
    // Past the loop's end it waits, and is not late: the loop may be cleared.
    give(&mut machine, seek(0.0, At::Beat(beat(5.0))), 30_000);
    assert_eq!(machine.deadline(), Some(frame(120_000)));
    assert!(machine.advance(frame(120_000)).is_some());
    assert_eq!((machine.pending(), machine.deadline()), (1, None));
    assert_eq!(machine.late_commands(), 0);
}

#[test]
fn a_time_already_past_applies_now_and_is_counted() {
    let mut machine = rolling();
    give(&mut machine, seek(8.0, At::Frame(frame(100))), 48_000);
    assert_eq!(machine.deadline(), Some(frame(48_000)));
    let sought = machine.advance(frame(48_000)).unwrap();
    assert_eq!(beat_on(sought, 48_000), beat(8.0));
    assert_eq!(machine.late_commands(), 1);

    // A beat behind the position, with no loop to return to it.
    give(&mut machine, seek(2.0, At::Beat(beat(1.0))), 60_000);
    assert_eq!(machine.deadline(), Some(frame(60_000)));
    let again = machine.advance(frame(60_000)).unwrap();
    assert_eq!(beat_on(again, 60_000), beat(2.0));
    assert_eq!(machine.late_commands(), 2);

    // A grid line that `advance` is called past applies on the line, and is not late.
    give(
        &mut machine,
        stop(StopMode::Pause, At::NextGrid(length(1.0))),
        60_001,
    );
    assert_eq!(machine.deadline(), Some(frame(84_000)));
    let paused = machine.advance(frame(90_000)).unwrap();
    assert_eq!(beat_on(paused, 90_000), beat(3.0));
    assert_eq!(machine.late_commands(), 2);
}

#[test]
fn the_next_block_is_never_late() {
    let mut machine = machine();
    give(&mut machine, play(At::NextBlock), 0);
    let transport = machine.advance(frame(512)).unwrap();
    assert_eq!(beat_on(transport, 24_000), beat(1.0));
    assert_eq!(machine.late_commands(), 0);
}

#[test]
fn commands_due_on_one_frame_apply_in_the_order_given() {
    let last = |first: f64, second: f64| {
        let mut machine = rolling();
        give(&mut machine, seek(first, At::Frame(frame(64))), 0);
        give(&mut machine, seek(second, At::Frame(frame(64))), 0);
        let transport = machine.advance(frame(64)).unwrap();
        assert_eq!(transport.position_at(frame(64)).jumps, Jumps::new(2));
        beat_on(transport, 64)
    };
    assert_eq!(last(4.0, 9.0), beat(9.0));
    assert_eq!(last(9.0, 4.0), beat(4.0));
}

/// The next block is the frame the command is given for, whenever `advance` is called.
#[test]
fn the_next_block_is_the_frame_a_command_is_given_for() {
    let mut machine = rolling();
    give(&mut machine, seek(4.0, At::Frame(frame(64))), 0);
    give(&mut machine, seek(9.0, At::NextBlock), 32);
    let given = machine.transport();
    assert_eq!(beat_on(given.at(frame(32)), 32), beat(9.0));
    assert_eq!(beat_on(given.at(frame(64)), 64), beat(4.0));
    assert_eq!(beat_on(machine.advance(frame(64)).unwrap(), 64), beat(4.0));
}

/// The beat waits while stopped and is due on the frame playback starts on it.
#[test]
fn a_command_made_due_by_a_change_applies_in_the_same_call() {
    let mut machine = machine();
    give(&mut machine, seek(8.0, At::Beat(Beat::ZERO)), 0);
    give(&mut machine, play(At::NextBlock), 0);
    assert_eq!(
        beat_on(machine.advance(frame(100)).unwrap(), 24_000),
        beat(9.0)
    );
    assert_eq!((machine.pending(), machine.deadline()), (0, None));
    assert_eq!(machine.late_commands(), 0);
}

/// At 123 BPM a loop of one beat wraps for the 41st time on frame 960 000. Each change counts
/// the position from a new frame, part way through a frame.
#[test]
fn a_change_does_not_round_the_laps_of_a_loop() {
    let looped = playing(stopped(tempo(123.0)), 0, 0.0)
        .with_loop(Some(region(0.0, 1.0)))
        .unwrap();
    let mut machine = Machine::new(looped);
    for at in [100_001, 333_337, 700_003] {
        give(&mut machine, looping(None, At::NextBlock), at);
        give(
            &mut machine,
            looping(Some(region(0.0, 1.0)), At::NextBlock),
            at,
        );
        assert!(machine.advance(frame(at)).is_some());
    }
    let transport = machine.transport();
    let jumps = |at| transport.position_at(frame(at)).jumps.get();
    assert_eq!((jumps(959_999), jumps(960_000)), (40, 41));
}

/// The tempo change does not move the grid line that another command was due on with it.
#[test]
fn commands_due_together_are_not_moved_by_one_another() {
    let mut machine = rolling();
    let bar = At::NextGrid(length(4.0));
    give(&mut machine, retempo(tempo(90.0), bar), 10);
    give(&mut machine, seek(32.0, bar), 10);
    let transport = machine.advance(frame(96_000)).unwrap();
    assert_eq!(beat_on(transport, 96_000), beat(32.0));
    assert_eq!(transport.tempo_map(), &tempo(90.0));
    assert_eq!((machine.pending(), machine.late_commands()), (0, 0));
}

#[test]
fn a_command_that_changes_nothing_publishes_nothing() {
    let mut machine = rolling();
    for command in [
        play(At::NextBlock),
        looping(None, At::NextBlock),
        retempo(tempo(120.0), At::NextBlock),
    ] {
        give(&mut machine, command, 100);
        assert_eq!(machine.advance(frame(100)), None);
    }
    assert_eq!(machine.pending(), 0);
}

#[test]
fn a_full_queue_gives_the_command_back() {
    let mut machine = rolling();
    for _ in 0..Machine::CAPACITY {
        give(&mut machine, play(At::NextBlock), 0);
    }
    let command = retempo(tempo(77.0), At::Frame(frame(5)));
    let refused = machine.command(command.clone(), Frame::ZERO).unwrap_err();
    assert_eq!(refused, CommandError::Full(command.clone()));
    assert_eq!(refused.into_command(), command);
    assert_eq!(machine.pending(), Machine::CAPACITY);
}

#[test]
fn a_figure_that_is_none_is_refused() {
    let mut machine = machine();
    for command in [
        seek(f64::NAN, At::NextBlock),
        seek(1.0, At::Beat(beat(f64::INFINITY))),
        play(At::NextGrid(length(0.0))),
    ] {
        let refused = machine.command(command, Frame::ZERO);
        assert!(
            matches!(refused, Err(CommandError::Invalid(_))),
            "{refused:?}"
        );
    }
    let refused = machine.command(play(At::Beat(beat(4.0))), Frame::ZERO);
    assert!(matches!(refused, Err(CommandError::PlayAtBeat(_))));
    assert_eq!(machine.pending(), 0);
}

/// 64 frames are 1/375 of a beat at 120 BPM: this loop of 1/300 is long enough there, and at
/// 240 BPM spans 40 frames.
#[test]
fn a_loop_that_would_be_too_short_is_refused_at_the_call() {
    let short = region(0.0, 1.0 / 300.0);
    let too_short = |machine: &mut Machine, command: Command| {
        let refused = machine.command(command.clone(), Frame::ZERO);
        match refused {
            Err(CommandError::LoopTooShort {
                command: back,
                reason,
            }) => {
                assert_eq!(back, command);
                assert_eq!(reason.region, short);
            }
            other => panic!("not refused: {other:?}"),
        }
    };
    let fast = retempo(tempo(240.0), At::NextBlock);
    let set = looping(Some(short), At::NextBlock);

    // Against what is in force.
    let mut machine = rolling();
    apply(&mut machine, set.clone(), 0);
    too_short(&mut machine, fast.clone());
    let mut machine = Machine::new(stopped(tempo(240.0)));
    too_short(&mut machine, set.clone());

    // Against what is pending.
    let mut machine = rolling();
    give(&mut machine, set.clone(), 0);
    too_short(&mut machine, fast.clone());
    let mut machine = rolling();
    give(&mut machine, fast, 0);
    too_short(&mut machine, set);
}

/// Postpones what takes effect on `computed` or later to `to`.
fn move_waiting(machine: &mut Machine, computed: u64, to: u64) {
    machine.postpone(frame(computed), frame(to));
}

fn state_on(transport: &Transport, at: u64) -> PlayState {
    transport.at(frame(at)).position_at(frame(at)).state
}

#[test]
fn a_command_postponed_does_what_one_given_later_does() {
    let commands = [
        vec![play(At::NextBlock)],
        vec![play(At::NextBlock), seek(8.0, At::NextBlock)],
        vec![
            play(At::Frame(frame(100))),
            stop(StopMode::Stop, At::NextBlock),
        ],
        vec![
            play(At::NextBlock),
            stop(StopMode::Pause, At::Beat(beat(1.0))),
        ],
        vec![play(At::NextBar), seek(2.0, At::Frame(frame(90_000)))],
    ];
    for commands in commands {
        let (mut moved, mut late) = (machine(), machine());
        for command in &commands {
            give(&mut moved, command.clone(), 0);
            give(&mut late, command.clone(), 30_000);
        }
        move_waiting(&mut moved, 0, 30_000);
        assert_eq!(moved.deadline(), late.deadline(), "{commands:?}");
        for end in (0..200_000).step_by(1_000) {
            let position = |machine: &Machine| {
                let transport = machine.transport().at(frame(end));
                transport.position_at(frame(end))
            };
            let (moved_to, given_late) = (position(&moved), position(&late));
            assert_eq!(moved_to, given_late, "{commands:?} on {end}");
        }
        moved.advance(frame(200_000));
        late.advance(frame(200_000));
        assert_eq!(moved.finished(), late.finished(), "{commands:?}");
    }
}

/// `advance` has not been called for ten seconds: the play took effect all the same.
#[test]
fn a_command_that_took_effect_is_not_postponed_though_not_advanced_to() {
    let mut machine = machine();
    give(&mut machine, play(At::NextBlock), 0);
    move_waiting(&mut machine, 480_000, 484_800);
    assert_eq!(state_on(machine.transport(), 0), PlayState::Playing);
    assert_eq!(
        beat_on(machine.transport().at(frame(480_000)), 480_000),
        beat(20.0)
    );
}

/// Advanced to 4096 while a reader has computed to 8896, past the play on 4800.
#[test]
fn a_command_a_reader_is_past_is_not_postponed() {
    let mut machine = machine();
    give(&mut machine, play(At::NextBlock), 4_800);
    machine.advance(frame(4_096));
    move_waiting(&mut machine, 8_896, 13_696);
    assert_eq!(state_on(machine.transport(), 8_704), PlayState::Playing);
    assert_eq!(state_on(machine.transport(), 4_800), PlayState::Playing);
}

/// A play on `computed` itself is computed by nobody, and moves.
#[test]
fn a_command_on_the_first_frame_not_computed_is_postponed() {
    let mut machine = machine();
    give(&mut machine, play(At::Frame(frame(600))), 0);
    move_waiting(&mut machine, 600, 700);
    assert_eq!(state_on(machine.transport(), 600), PlayState::Stopped);
    assert_eq!(state_on(machine.transport(), 700), PlayState::Playing);
    move_waiting(&mut machine, 699, 900);
    assert_eq!(state_on(machine.transport(), 900), PlayState::Playing);
    assert_eq!(state_on(machine.transport(), 700), PlayState::Stopped);
}

/// The cut snapshot has nothing from its frame on, and taking it leaves the machine as it was.
#[test]
fn a_snapshot_until_a_frame_has_only_the_changes_before_it() {
    let mut machine = machine();
    give(&mut machine, play(At::Frame(frame(1_000))), 0);
    give(&mut machine, seek(8.0, At::Frame(frame(2_000))), 0);
    let before = machine.transport().clone();
    let cut = before.until(frame(2_000));
    let changes = |transport: &Transport| {
        std::iter::successors(transport.next_change(), |(_, after)| after.next_change())
            .map(|(on, _)| on.get())
            .collect::<Vec<_>>()
    };
    assert_eq!(changes(&before), [1_000, 2_000]);
    assert_eq!(changes(&cut), [1_000]);
    assert_eq!(changes(&before.until(frame(1_000))), [0; 0]);
    assert_eq!(changes(&before.until(frame(2_001))), [1_000, 2_000]);
    assert_eq!(
        beat_on(cut.at(frame(2_000)), 2_000),
        beat(1_000.0 / 24_000.0)
    );
    assert_eq!(machine.transport(), &before);
    assert_eq!(machine.deadline(), Some(frame(1_000)));
}

/// Readers render past the cut on the cut snapshot: what waits between is played by nobody, and
/// moves.
#[test]
fn what_waits_between_the_cut_and_what_was_rendered_since_is_postponed() {
    let mut machine = machine();
    give(&mut machine, play(At::Frame(frame(600))), 0);
    let computed = frame(512);
    let cut = machine.transport().until(computed);
    // Two blocks of 512 more, past the frame of the play.
    let rendered = frame(1_536);
    assert!(!cut.plays_in(computed..rendered));
    let whole = machine.postpone(computed, frame(2_000));
    assert_eq!(state_on(whole, 1_999), PlayState::Stopped);
    assert_eq!(state_on(whole, 2_000), PlayState::Playing);
}

/// Letting what waits go no later than where it is leaves it there.
#[test]
fn nothing_is_postponed_to_an_earlier_frame() {
    let mut machine = machine();
    give(&mut machine, play(At::Frame(frame(600))), 0);
    move_waiting(&mut machine, 600, 100);
    assert_eq!(state_on(machine.transport(), 599), PlayState::Stopped);
    assert_eq!(state_on(machine.transport(), 600), PlayState::Playing);
}

/// The play is due after the frame everything moves behind, so the machine's own snapshot stays as
/// it was. The readers have the one that is cut off before the play, so they need it all the same.
#[test]
fn postpone_gives_the_play_back_though_nothing_moves() {
    let mut machine = machine();
    give(&mut machine, play(At::Frame(frame(10_000))), 0);
    let before = machine.transport().clone();
    let cut = before.until(frame(512));
    assert_eq!(state_on(&cut, 10_000), PlayState::Stopped);
    let whole = machine.postpone(frame(512), frame(2_000));
    assert_eq!(state_on(whole, 10_000), PlayState::Playing);
    assert_eq!(whole, &before);
}

/// Also with nothing waiting: a command given after overtakes none.
#[test]
fn a_command_given_after_a_postpone_comes_no_earlier() {
    let mut machine = machine();
    machine.postpone(frame(0), frame(600));
    assert_eq!(machine.earliest_frame(frame(100)), frame(600));
    give(&mut machine, play(At::NextBlock), 100);
    assert_eq!(machine.deadline(), Some(frame(600)));
}
