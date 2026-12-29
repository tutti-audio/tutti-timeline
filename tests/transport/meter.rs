//! A change of meter map moves the bar lines and the grid, and with them what is queued for a
//! grid line, and leaves the position where it is.
//!
//! At 120 BPM a beat is 24 000 frames. The maps: 4/4 throughout has the lines of a grid of 4
//! beats on beats 0, 4, 8 (frames 0, 96 000, 192 000); 4/4 with 3/4 from beat 2 has them on
//! beats 0, 2, 6, 10 (frames 0, 48 000, 144 000, 240 000).

use crate::common::*;
use tutti_music::{MeterMap, TimeSignature};
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, Playback, StopMode, Transport};
use tutti_units::{Beat, Frame};

fn three_from_beat_2() -> MeterMap {
    meter(&[(0.0, 4, 4), (2.0, 3, 4)])
}

/// Playing from beat 0 since frame 0, in 4/4.
fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn remeter(map: MeterMap, at: At) -> Command {
    Command::Meter { map, at }
}

fn give(machine: &mut Machine, command: Command, now: u64) {
    machine.command(command, frame(now)).unwrap();
}

/// A pause queued for the next line of a grid of `grid` beats.
fn pause_on(grid: f64) -> Command {
    Command::Stop {
        at: At::NextGrid(length(grid)),
        mode: StopMode::Pause,
    }
}

fn play_on(grid: f64) -> Command {
    Command::Play {
        at: At::NextGrid(length(grid)),
    }
}

/// Queues `command` for the next line of 4 beats at frame 1 000, changes to 3/4 from beat 2 on
/// `change`, and returns the frame `command` is then due on.
fn due_after_a_change_on(mut machine: Machine, command: Command, change: u64) -> (Machine, Frame) {
    give(&mut machine, command, 1_000);
    assert_eq!(machine.deadline(), Some(frame(96_000)));
    give(
        &mut machine,
        remeter(three_from_beat_2(), At::Frame(frame(change))),
        1_000,
    );
    assert_eq!(machine.deadline(), Some(frame(change)));
    let changed = machine.advance(frame(change)).expect("a new meter map");
    assert_eq!(changed.meter_map(), &three_from_beat_2());
    let due = machine.deadline().expect("the command is still queued");
    (machine, due)
}

/// Before the old line: the new one is earlier than it (frame 48 000), or, once that has passed,
/// later (frame 144 000). The one passed is not taken late.
#[test]
fn a_queued_stop_or_start_takes_the_first_new_line_from_the_change() {
    let stopping: fn() -> Machine = rolling;
    let starting: fn() -> Machine = || Machine::new(stopped(tempo(120.0)));
    for (machine, command, plays) in [
        (stopping, pause_on(4.0), false),
        (starting, play_on(4.0), true),
    ] {
        for (change, due) in [(30_000, 48_000), (60_000, 144_000)] {
            let (mut machine, on) = due_after_a_change_on(machine(), command.clone(), change);
            assert_eq!(on, frame(due), "{command:?}, change on {change}");
            assert_eq!(machine.advance(frame(due - 1)), None);
            let applied = machine.advance(frame(due)).unwrap();
            assert_eq!(
                matches!(applied.playback(), Playback::Playing { .. }),
                plays
            );
            assert_eq!(machine.late_commands(), 0);
        }
    }
}

/// A change on the frame of a new line: the command queued is due on it, in the same advance.
#[test]
fn a_change_on_a_new_line_applies_the_queued_command_with_it() {
    let mut machine = rolling();
    give(&mut machine, pause_on(4.0), 1_000);
    let change = remeter(three_from_beat_2(), At::Frame(frame(48_000)));
    give(&mut machine, change, 1_000);
    let applied = machine.advance(frame(48_000)).unwrap();
    assert_eq!(applied.playback(), Playback::Stopped { beat: beat(2.0) });
    assert_eq!((machine.pending(), machine.late_commands()), (0, 0));
}

/// What has applied on the old line stays applied.
#[test]
fn a_change_after_the_old_line_takes_nothing_back() {
    let mut machine = rolling();
    give(&mut machine, pause_on(4.0), 1_000);
    machine.advance(frame(96_000)).unwrap();
    give(
        &mut machine,
        remeter(three_from_beat_2(), At::Frame(frame(100_000))),
        96_000,
    );
    let changed = machine.advance(frame(100_000)).unwrap();
    assert_eq!(changed.playback(), Playback::Stopped { beat: beat(4.0) });
    assert_eq!((machine.pending(), machine.late_commands()), (0, 0));
}

/// Timed for the next line, the change is due on a line of the map it replaces, frame 96 000,
/// and what is due there by that map applies there too, though the new map has no line on it.
#[test]
fn what_is_due_on_the_frame_of_the_change_applies_on_it() {
    let mut machine = rolling();
    // The change is given first: the pause is due on the frame although the map that names it
    // has gone by the time it applies.
    give(
        &mut machine,
        remeter(three_from_beat_2(), At::NextGrid(length(4.0))),
        1_000,
    );
    give(&mut machine, pause_on(4.0), 1_000);
    assert_eq!(machine.deadline(), Some(frame(96_000)));
    let applied = machine.advance(frame(96_000)).unwrap();
    assert_eq!(applied.playback(), Playback::Stopped { beat: beat(4.0) });
    assert_eq!(applied.meter_map(), &three_from_beat_2());
    assert_eq!((machine.pending(), machine.late_commands()), (0, 0));
}

/// From beat 1 to beat 5 a lap is 96 000 frames and the first wrap is on frame 120 000. At frame
/// 100 000 the next line of 4 is beat 4 of the second lap, frame 192 000; with 3/4 from beat 2
/// it is beat 2 of that lap, frame 144 000.
#[test]
fn a_queued_stop_takes_the_new_line_of_the_next_lap() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(1.0, 5.0)))
        .unwrap();
    let mut machine = Machine::new(looped);
    give(&mut machine, pause_on(4.0), 100_000);
    assert_eq!(machine.deadline(), Some(frame(192_000)));
    let change = remeter(three_from_beat_2(), At::Frame(frame(110_000)));
    give(&mut machine, change, 100_000);
    machine.advance(frame(110_000)).unwrap();
    assert_eq!(machine.deadline(), Some(frame(144_000)));
    let applied = machine.advance(frame(144_000)).unwrap();
    assert_eq!(applied.playback(), Playback::Stopped { beat: beat(2.0) });
}

/// Tempo linear in time from 90 to 171 BPM over 8 beats, `D = 8 * 60 / 130.5` seconds: beat `b`
/// is at the `t` where `(90 t + 81 t² / 2D) / 60 = b`, which puts beats 2, 4 and 6 at frames
/// 56 005.3, 101 659.0 and 141 190.1: each is read on the frame after.
#[test]
fn a_queued_stop_takes_the_new_line_in_a_tempo_ramp() {
    for (change, due) in [(30_000, 56_006), (70_000, 141_191)] {
        let mut machine = Machine::new(playing(stopped(ramp()), 0, 0.0));
        give(&mut machine, pause_on(4.0), 1_000);
        assert_eq!(machine.deadline(), Some(frame(101_660)));
        give(
            &mut machine,
            remeter(three_from_beat_2(), At::Frame(frame(change))),
            1_000,
        );
        machine.advance(frame(change)).unwrap();
        assert_eq!(machine.deadline(), Some(frame(due)), "change on {change}");
    }
}

fn pending(at: f64, on: u64) -> Option<QueuedJump> {
    Some(QueuedJump {
        beat: beat(at),
        frame: frame(on),
        rolls: true,
    })
}

/// A queued meter change moves the frame of what waits for a line after it.
#[test]
fn a_queued_jump_is_restated_under_the_new_map() {
    let seek = Command::Seek {
        to: beat(9.0),
        at: At::NextGrid(length(4.0)),
    };
    for (mut machine, command, to) in [
        (rolling(), seek, 9.0),
        (Machine::new(stopped(tempo(120.0))), play_on(4.0), 0.0),
    ] {
        give(&mut machine, command, 1_000);
        assert_eq!(queued_jump(machine.transport()), pending(to, 96_000));
        let change = remeter(three_from_beat_2(), At::Frame(frame(30_000)));
        let given = machine.command(change, frame(1_000)).unwrap();
        assert_eq!(queued_jump(given.transport.unwrap()), pending(to, 48_000));
        let changed = machine.advance(frame(30_000)).unwrap();
        assert_eq!(queued_jump(changed), pending(to, 48_000));
    }
}

/// Every reading of where the song is, frame for frame and bit for bit, with and without a
/// change of meter on frame 50 001, in a ramp and a loop that has wrapped before and wraps after.
#[test]
fn the_position_is_the_same_to_the_bit_with_and_without_the_change() {
    let start = playing(stopped(ramp()), 100, 0.3)
        .with_loop(Some(region(0.5, 2.5)))
        .unwrap();
    let mut machine = Machine::new(start.clone());
    let change = remeter(meter(&[(0.0, 3, 4)]), At::Frame(frame(100_001)));
    give(&mut machine, change, 0);
    let changed = machine.advance(frame(100_001)).unwrap();
    assert!(changed.position_at(frame(100_001)).jumps.get() > 0);

    let bits = |transport: &Transport, at: u64| {
        let p = transport.position_at(frame(at));
        let bits = (p.beat.get().to_bits(), p.tempo.get().to_bits());
        (bits, p.state, p.jumps)
    };
    let mut bars_differ = false;
    for at in 100_001..400_000 {
        assert_eq!(bits(changed, at), bits(&start, at), "frame {at}");
        bars_differ |= changed.position_at(frame(at)).bar != start.position_at(frame(at)).bar;
    }
    assert!(bars_differ, "the two maps read alike");
    let span = frame(100_001)..frame(400_000);
    assert!(changed.runs(span.clone()).eq(start.runs(span.clone())));
    assert_eq!(
        changed.jumps_between(span.start, span.end),
        start.jumps_between(span.start, span.end)
    );
    assert_eq!(changed.playback(), start.playback());
    assert_eq!(changed.roll_frame(), start.roll_frame());
    assert_eq!(changed.locate_id(), start.locate_id());
}

/// The bar of beat `at`, as `(bar, beat in bar)`.
fn bar(transport: &Transport, at: f64) -> (i64, u32) {
    let on = (at * 24_000.0) as u64;
    let position = transport.position_at(frame(on)).bar;
    (position.bar.get(), position.beat_in_bar.get())
}

/// A whole new map counts its bars from beat 0; one that keeps the changes before beat 6 keeps
/// the bars before it, and the bar it cuts short there is counted.
#[test]
fn bars_are_numbered_by_the_new_map() {
    let three_four = TimeSignature::from_numbers(3, 4).unwrap();
    let from_6 = MeterMap::default()
        .with_change_at(beat(6.0), three_four)
        .unwrap()
        .unwrap();
    let changed = |map| {
        let mut machine = rolling();
        give(&mut machine, remeter(map, At::NextBlock), 180_000);
        machine.advance(frame(180_000)).unwrap().clone()
    };
    let before = rolling().transport().clone();
    assert_eq!([bar(&before, 5.0), bar(&before, 9.0)], [(2, 2), (3, 2)]);
    let whole = changed(meter(&[(0.0, 3, 4)]));
    assert_eq!([bar(&whole, 5.0), bar(&whole, 9.0)], [(2, 3), (4, 1)]);
    let kept = changed(from_6);
    assert_eq!(
        [bar(&kept, 5.0), bar(&kept, 6.0), bar(&kept, 9.0)],
        [(2, 2), (3, 1), (4, 1)]
    );
}

/// Of two maps on one frame the last given stands.
#[test]
fn of_two_meter_maps_on_one_frame_the_last_stands() {
    let at = At::Frame(frame(30_000));
    let waltz = meter(&[(0.0, 3, 4)]);
    for (first, last) in [
        (three_from_beat_2(), waltz.clone()),
        (waltz, three_from_beat_2()),
    ] {
        let mut machine = rolling();
        give(&mut machine, remeter(first, at), 0);
        give(&mut machine, remeter(last.clone(), at), 0);
        assert_eq!(machine.advance(frame(30_000)).unwrap().meter_map(), &last);
    }
}

/// A tempo map and a meter map on one frame give one snapshot in either order. At frame 30 000
/// the beat is 1.25, and at 60 BPM beat 2 is 36 000 frames on.
#[test]
fn a_tempo_and_a_meter_change_on_one_frame_apply_in_either_order() {
    let at = At::Frame(frame(30_000));
    let slower = Command::Tempo {
        map: TempoMap::constant(bpm(60.0)),
        at,
    };
    let change = remeter(three_from_beat_2(), at);
    let mut snapshots = Vec::new();
    for commands in [[slower.clone(), change.clone()], [change, slower]] {
        let mut machine = rolling();
        give(&mut machine, pause_on(4.0), 1_000);
        for command in commands {
            give(&mut machine, command, 1_000);
        }
        snapshots.push(machine.advance(frame(30_000)).unwrap().clone());
        assert_eq!(machine.deadline(), Some(frame(66_000)));
    }
    assert_eq!(snapshots[0], snapshots[1]);
}

#[test]
fn the_meter_map_in_force_publishes_nothing() {
    let mut machine = rolling();
    let same = remeter(MeterMap::default(), At::Frame(Frame::new(30_000)));
    give(&mut machine, same, 0);
    assert_eq!(machine.advance(frame(30_000)), None);
    assert_eq!(machine.pending(), 0);
    assert_eq!(
        machine.transport().position_at(frame(48_000)).beat,
        Beat::new(2.0)
    );
}
