//! `At::NextBar`: the next bar line of the meter in force, through changes of meter, tempo and
//! loop.
//!
//! At 120 BPM a beat is 24 000 frames. A bar of 4/4 is 4 beats, of 3/4 3 beats and of 7/8 3.5.

use crate::common::*;
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, PendingJump, Playback, StopMode, Transport};
use tutti_units::{Beat, Frame};

/// Playing from beat 0 since frame 0, in 4/4.
fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn still() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn metered(changes: &[(f64, u32, u32)]) -> Transport {
    Transport::new(tempo(120.0), meter(changes), RATE, BLOCK)
}

fn give(machine: &mut Machine, command: Command, now: u64) {
    machine.command(command, frame(now)).unwrap();
}

const PAUSE: Command = Command::Stop {
    at: At::NextBar,
    mode: StopMode::Pause,
};
const PLAY: Command = Command::Play { at: At::NextBar };

fn seek(to: f64) -> Command {
    Command::Seek {
        to: beat(to),
        at: At::NextBar,
    }
}

fn remeter(map: MeterMap, on: u64) -> Command {
    Command::Meter {
        map,
        at: At::Frame(frame(on)),
    }
}

/// Queues `command` on `queued`, where it is due on `old`, changes to `map` on `change`, and
/// returns the frame it is then due on, checking that it applies there and is not late.
fn moved(
    mut machine: Machine,
    command: Command,
    queued: u64,
    old: u64,
    map: &MeterMap,
    change: u64,
) -> Frame {
    give(&mut machine, command, queued);
    assert_eq!(machine.deadline(), Some(frame(old)));
    give(&mut machine, remeter(map.clone(), change), queued);
    machine.advance(frame(change)).expect("a new meter map");
    let due = machine.deadline().expect("the command is still queued");
    assert_eq!(machine.advance(frame(due.get() - 1)), None);
    machine.advance(due).expect("the command applies");
    assert_eq!((machine.pending(), machine.late_commands()), (0, 0));
    due
}

/// The command queued for the next bar, `(command, machine)`: a pause while playing and a play
/// while stopped, which counts on the engine's clock.
fn stop_and_start() -> [(Command, fn() -> Machine); 2] {
    [(PAUSE, rolling), (PLAY, still)]
}

/// Lines of 3/4 from beat 0 are on beats 0, 3 and 6: frames 0, 72 000 and 144 000.
#[test]
fn a_stop_or_start_follows_a_change_to_three_four_from_beat_0() {
    let waltz = meter(&[(0.0, 3, 4)]);
    for (command, machine) in stop_and_start() {
        for (change, due) in [(30_000, 72_000), (80_000, 144_000)] {
            let on = moved(machine(), command.clone(), 1_000, 96_000, &waltz, change);
            assert_eq!(on, frame(due), "{command:?}, change on {change}");
        }
    }
}

/// With 3/4 from beat 4 the lines are on beats 0, 4, 7 and 10: frames 0, 96 000, 168 000 and
/// 240 000.
#[test]
fn a_stop_or_start_follows_a_change_to_three_four_from_beat_4() {
    let map = meter(&[(0.0, 4, 4), (4.0, 3, 4)]);
    for (command, machine) in stop_and_start() {
        for (change, due) in [(110_000, 168_000), (170_000, 240_000)] {
            let on = moved(machine(), command.clone(), 100_000, 192_000, &map, change);
            assert_eq!(on, frame(due), "{command:?}, change on {change}");
        }
    }
}

/// Lines of 7/8 are on beats 0, 3.5 and 7: frames 0, 84 000 and 168 000. After a bar of 4/4
/// they are on beats 4, 7.5 and 11: frames 96 000, 180 000 and 264 000.
#[test]
fn a_stop_follows_a_change_to_seven_eight() {
    let whole = meter(&[(0.0, 7, 8)]);
    let after_a_bar = meter(&[(0.0, 4, 4), (4.0, 7, 8)]);
    for (map, queued, old, change, due) in [
        (&whole, 1_000, 96_000, 30_000, 84_000),
        (&whole, 1_000, 96_000, 90_000, 168_000),
        (&after_a_bar, 100_000, 192_000, 110_000, 180_000),
        (&after_a_bar, 100_000, 192_000, 181_000, 264_000),
    ] {
        let on = moved(rolling(), PAUSE, queued, old, map, change);
        assert_eq!(on, frame(due), "change on {change}");
    }
}

/// On a line's frame the next bar is that frame, and a frame later it is the line after,
/// although the meter map still reads the beat as on the line.
#[test]
fn a_frame_on_a_bar_line_is_it_and_the_next_one_is_past_it() {
    let transport = playing(stopped(tempo(120.0)), 0, 0.0);
    for (from, line) in [
        (0, 0),
        (1, 96_000),
        (96_000, 96_000),
        (96_001, 192_000),
        (96_023, 192_000),
        (96_025, 192_000),
    ] {
        assert_eq!(
            transport.next_bar_frame(frame(from)),
            Some(frame(line)),
            "from {from}"
        );
    }
    let mut machine = rolling();
    give(&mut machine, PAUSE, 96_000);
    assert_eq!(machine.deadline(), Some(frame(96_000)));
}

/// A change of signature is a bar line however close after one it comes: beat 4.0005 is on
/// frame 96 012.
#[test]
fn a_change_of_signature_just_past_a_bar_line_is_the_next_one() {
    let transport = playing(metered(&[(0.0, 4, 4), (4.0005, 3, 4)]), 0, 0.0);
    assert_eq!(transport.next_bar_frame(frame(96_001)), Some(frame(96_012)));
    assert_eq!(
        transport.next_bar_frame(frame(96_013)),
        Some(frame(168_012))
    );
}

/// Before beat 0 the first signature's bars go on backwards: from beat -6, the lines of 4/4
/// are on beats -4 and 0, and those of 3/4 on -3 and 0.
#[test]
fn bar_lines_go_on_backwards_before_beat_0() {
    for (changes, lines) in [
        ((0.0, 4, 4), [48_000, 144_000]),
        ((0.0, 3, 4), [72_000, 144_000]),
    ] {
        let transport = playing(metered(&[changes]), 0, -6.0);
        assert_eq!(transport.next_bar_frame(frame(1)), Some(frame(lines[0])));
        assert_eq!(
            transport.next_bar_frame(frame(lines[0] + 1)),
            Some(frame(lines[1]))
        );
    }
}

/// Stopped, the bars are counted on the engine's clock, whatever beat the position stays on and
/// whatever loop is set. In the ramp beat 4 is at frame 101 659.0.
#[test]
fn a_stopped_transport_counts_its_bars_on_the_engines_clock() {
    let elsewhere = stopped(tempo(120.0))
        .with_playback(Playback::Stopped { beat: beat(9.5) })
        .unwrap()
        .with_loop(Some(region(1.0, 2.0)))
        .unwrap();
    assert_eq!(elsewhere.next_bar_frame(frame(1_000)), Some(frame(96_000)));
    assert_eq!(
        stopped(ramp()).next_bar_frame(frame(1_000)),
        Some(frame(101_660))
    );
}

/// From beat 1 to beat 5 a lap is 96 000 frames and the first wrap is on frame 120 000: at frame
/// 100 000 the next bar line is beat 4 of the second lap, frame 192 000. With 3/4 from beat 2 it
/// is beat 2 of that lap, frame 144 000; beat 5 is the loop's end, which is not reached.
#[test]
fn a_queued_stop_follows_a_change_of_meter_in_a_loop() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(1.0, 5.0)))
        .unwrap();
    let map = meter(&[(0.0, 4, 4), (2.0, 3, 4)]);
    let on = moved(Machine::new(looped), PAUSE, 100_000, 192_000, &map, 110_000);
    assert_eq!(on, frame(144_000));
}

/// A loop from beat 3 to beat 5 is shorter than a bar and has the line on beat 4: once a lap of
/// 48 000 frames, from frame 96 000.
#[test]
fn a_loop_shorter_than_a_bar_reaches_its_line_each_lap() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(3.0, 5.0)))
        .unwrap();
    for (from, line) in [(1, 96_000), (96_001, 144_000), (144_001, 192_000)] {
        assert_eq!(looped.next_bar_frame(frame(from)), Some(frame(line)));
    }
}

/// A loop from just past the line on beat 4 does not hold that line, and does hold the one on
/// beat 8. The wrap on beat 9 is on frame 216 000, and beat 8 is 3.9995 beats into the lap.
#[test]
fn a_loop_that_starts_just_past_a_bar_line_reaches_the_line_after_it() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(4.0005, 9.0)))
        .unwrap();
    assert_eq!(looped.next_bar_frame(frame(200_000)), Some(frame(311_988)));
}

/// A loop from beat 1 to beat 3 has no bar line of 4/4 in it: the seek waits without a frame,
/// until the meter gives the loop a line (beat 2, frame 96 000) or the loop goes (beat 4, from
/// beat 1.33 on frame 80 000).
#[test]
fn a_loop_with_no_bar_line_keeps_the_command_waiting() {
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(region(1.0, 3.0)))
        .unwrap();
    let unloop = Command::Loop {
        region: None,
        at: At::Frame(frame(80_000)),
    };
    let remetered = remeter(meter(&[(0.0, 4, 4), (2.0, 3, 4)]), 80_000);
    for (change, due) in [(remetered, 96_000), (unloop, 144_000)] {
        let mut machine = Machine::new(looped.clone());
        give(&mut machine, seek(1.0), 1);
        assert_eq!(machine.deadline(), None);
        let waiting = Some(PendingJump {
            beat: beat(1.0),
            frame: None,
            rolls: true,
        });
        assert_eq!(machine.transport().pending_jump(), waiting);
        give(&mut machine, change, 1);
        machine.advance(frame(80_000)).unwrap();
        assert_eq!(machine.deadline(), Some(frame(due)));
    }
}

/// Tempo linear in time from 90 to 171 BPM over 8 beats puts beats 3, 4 and 6 at frames
/// 79 777.9, 101 659.0 and 141 190.1.
#[test]
fn a_queued_stop_follows_a_change_of_meter_in_a_tempo_ramp() {
    let waltz = meter(&[(0.0, 3, 4)]);
    for (change, due) in [(30_000, 79_778), (90_000, 141_191)] {
        let machine = Machine::new(playing(stopped(ramp()), 0, 0.0));
        let on = moved(machine, PAUSE, 1_000, 101_660, &waltz, change);
        assert_eq!(on, frame(due), "change on {change}");
    }
}

/// At frame 30 000 the beat is 1.25, and at 60 BPM the 2.75 beats to the bar line are
/// 132 000 frames.
#[test]
fn a_queued_stop_follows_a_change_of_tempo() {
    let mut machine = rolling();
    give(&mut machine, PAUSE, 1_000);
    let slower = Command::Tempo {
        map: TempoMap::constant(bpm(60.0)),
        at: At::Frame(frame(30_000)),
    };
    give(&mut machine, slower, 1_000);
    machine.advance(frame(30_000)).unwrap();
    assert_eq!(machine.deadline(), Some(frame(162_000)));
}

#[test]
fn a_pending_jump_for_the_next_bar_is_restated_under_the_new_meter() {
    let waltz = meter(&[(0.0, 3, 4)]);
    let pending = |to: f64, on: u64| {
        Some(PendingJump {
            beat: Beat::new(to),
            frame: Some(frame(on)),
            rolls: true,
        })
    };
    for (command, machine, to) in [
        (seek(9.0), rolling as fn() -> Machine, 9.0),
        (PLAY, still, 0.0),
    ] {
        let mut machine = machine();
        give(&mut machine, command, 1_000);
        assert_eq!(machine.transport().pending_jump(), pending(to, 96_000));
        give(&mut machine, remeter(waltz.clone(), 30_000), 1_000);
        let changed = machine.advance(frame(30_000)).unwrap();
        assert_eq!(changed.pending_jump(), pending(to, 72_000));
    }
}
