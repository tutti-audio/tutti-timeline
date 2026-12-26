//! The changes a snapshot holds after it, and what readers on different frames hear of them.
//! At 120 BPM and 48 kHz a beat is 24 000 frames.

use crate::common::*;
use assert_no_alloc::assert_no_alloc;
use tutti_timeline::{At, Command, Machine, Playback, Run, StopMode, Transport};

fn on(at: u64) -> At {
    At::Frame(frame(at))
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn stop(mode: StopMode, at: At) -> Command {
    Command::Stop { at, mode }
}

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

fn still() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn given(mut machine: Machine, commands: &[Command]) -> Machine {
    for command in commands {
        machine.command(command.clone(), frame(100)).unwrap();
    }
    machine
}

/// The frames of the changes queued in `transport`.
fn changes(transport: &Transport) -> Vec<u64> {
    std::iter::successors(transport.next_change(), |(_, after)| after.next_change())
        .map(|(on, _)| on.get())
        .collect()
}

/// One command of each kind, with a machine it changes.
fn every_command(at: At) -> [(Machine, Command); 6] {
    let (region, map) = (Some(region(0.0, 1.0)), tempo(60.0));
    [
        (still(), play(at)),
        (rolling(), stop(StopMode::Pause, at)),
        (rolling(), seek(8.0, at)),
        (rolling(), Command::Loop { region, at }),
        (rolling(), Command::Tempo { map, at }),
        (
            rolling(),
            Command::Meter {
                map: meter(&[(0.0, 3, 4)]),
                at,
            },
        ),
    ]
}

/// Whatever the command, a snapshot published when it is given holds the transport that the
/// machine makes on its frame, and holds it until then.
#[test]
fn a_change_of_every_kind_is_in_the_snapshot_from_the_command_on() {
    for (mut machine, command) in every_command(on(1_000)) {
        let before = machine.transport().clone();
        let given = machine
            .command(command.clone(), frame(100))
            .unwrap()
            .transport
            .cloned();
        let given = given.expect("the snapshot changed");
        let (frame_of, after) = given.next_change().expect("a change");
        assert_eq!(frame_of, frame(1_000), "{command:?}");
        assert_eq!(given.at(frame(999)).playback(), before.playback());
        assert_eq!(given.at(frame(999)).tempo_map(), before.tempo_map());
        assert_eq!(given.at(frame(1_000)), after);
        assert_eq!(machine.advance(frame(999)), None);
        assert_eq!(machine.advance(frame(1_000)), Some(after), "{command:?}");
        assert_ne!(after, &before);
    }
}

/// The frame `advance` is called on, late or not, changes nothing a reader hears.
#[test]
fn a_late_advance_makes_the_same_transport() {
    for (machine, command) in every_command(on(1_000)) {
        let on_time = |frames: &[u64]| {
            let mut machine = machine.clone();
            machine.command(command.clone(), frame(100)).unwrap();
            for at in frames {
                machine.advance(frame(*at));
            }
            assert_eq!(machine.late_commands(), 0);
            machine.transport().clone()
        };
        assert_eq!(on_time(&[1_000, 9_000]), on_time(&[9_000]), "{command:?}");
    }
}

/// Changes on different frames follow each other, and what is given for one frame is one change.
#[test]
fn changes_are_held_in_the_order_of_their_frames() {
    let commands = [
        seek(8.0, on(700)),
        stop(StopMode::Pause, on(400)),
        play(on(700)),
        Command::Tempo {
            map: tempo(60.0),
            at: on(500),
        },
    ];
    let machine = given(rolling(), &commands);
    let transport = machine.transport();
    assert_eq!(changes(transport), [400, 500, 700]);
    let paused = transport.at(frame(450));
    assert!(matches!(paused.playback(), Playback::Stopped { .. }));
    assert_eq!(transport.at(frame(500)).tempo_map(), &tempo(60.0));
    let last = transport.at(frame(10_000));
    assert_eq!(last.position_at(frame(700)).beat, beat(8.0));
    assert_eq!(
        last.playback(),
        Playback::Playing {
            since: frame(700),
            from: beat(8.0)
        }
    );
    assert_eq!(last.next_change(), None);
}

/// A tempo change queued before a beat moves the frame of what waits for the beat: at 60 BPM
/// from beat 1 on frame 24 000, beat 4 is on frame 168 000, and not on 96 000.
#[test]
fn a_change_moves_the_changes_after_it() {
    let at = At::Beat(beat(4.0));
    let mut machine = given(rolling(), &[seek(16.0, at)]);
    assert_eq!(changes(machine.transport()), [96_000]);
    let slower = Command::Tempo {
        map: tempo(60.0),
        at: on(24_000),
    };
    machine.command(slower, frame(100)).unwrap();
    assert_eq!(changes(machine.transport()), [24_000, 168_000]);
}

/// A command that waits for a beat has no frame while the transport is stopped, and has one as
/// soon as a start is queued.
#[test]
fn a_command_without_a_frame_is_held_once_it_has_one() {
    let mut machine = given(still(), &[seek(8.0, At::Beat(beat(2.0)))]);
    assert_eq!(changes(machine.transport()), [0; 0]);
    machine.command(play(on(500)), frame(100)).unwrap();
    assert_eq!(changes(machine.transport()), [500, 48_500]);
}

#[test]
fn a_command_that_will_change_nothing_is_no_change() {
    let machine = given(rolling(), &[play(on(500)), seek(1.0, on(600))]);
    assert_eq!(changes(machine.transport()), [600]);
}

/// The runs after a queued change are those of the snapshot that applies it, in a tempo ramp
/// (whose cuts are counted from the frame the transport rolled on) and across a loop's wrap.
#[test]
fn the_runs_after_a_change_are_those_of_the_snapshot_that_applies_it() {
    let ramped = || stopped(ramp()).with_loop(Some(region(0.0, 6.0))).unwrap();
    let rolling = || Machine::new(playing(ramped(), 3, 0.0));
    let still = || Machine::new(ramped());
    let cases: [(Machine, Vec<Command>); 5] = [
        (still(), vec![play(on(1_000))]),
        (still(), vec![seek(5.5, on(1_000))]),
        (rolling(), vec![seek(5.5, on(1_000))]),
        (
            rolling(),
            vec![stop(StopMode::Pause, on(400)), play(on(1_000))],
        ),
        (still(), vec![play(on(1_000)), seek(4.0, on(1_000))]),
    ];
    for (case, (machine, commands)) in cases.into_iter().enumerate() {
        let mut machine = given(machine, &commands);
        let span = frame(1_000)..frame(40_000);
        let ahead = machine.transport().at(frame(1_000));
        let ahead: Vec<Run> = ahead.runs(span.clone()).collect();
        machine.advance(frame(400));
        let applied = machine.advance(frame(1_000)).expect("a change");
        let after: Vec<Run> = applied.runs(span).collect();
        assert_eq!(ahead, after, "case {case}");
    }
}

/// A full queue, each command a change of its own: the last is found, and nothing allocates.
#[test]
fn the_transport_of_a_frame_is_found_behind_a_full_queue() {
    let mut machine = rolling();
    for k in 0..Machine::CAPACITY as u64 {
        machine
            .command(seek(k as f64, on(1_000 + k)), frame(0))
            .unwrap();
    }
    let transport = machine.transport();
    assert_eq!(changes(transport).len(), Machine::CAPACITY);
    let last = Machine::CAPACITY as u64 - 1;
    assert_no_alloc(|| {
        for k in 0..=last {
            let on = frame(1_000 + k);
            assert!(transport.at(on).position_at(on).beat == beat(k as f64));
        }
        assert!(transport.at(frame(999)).position_at(frame(0)).beat == beat(0.0));
        assert!(transport.at(frame(u64::MAX)).next_change().is_none());
    });
}

/// Building on a snapshot by hand starts from it alone.
#[test]
fn a_transport_made_from_a_snapshot_has_nothing_queued() {
    let snapshot = given(rolling(), &[seek(8.0, on(500))]).transport().clone();
    let looped = snapshot.clone().with_loop(None).unwrap();
    let moved = snapshot.clone().with_playback(snapshot.playback()).unwrap();
    let machine = Machine::new(snapshot);
    for transport in [&looped, &moved, machine.transport()] {
        assert_eq!(transport.next_change(), None);
    }
}

/// Each command that changes something counts one, the queued ones on their frames.
#[test]
fn a_snapshot_counts_the_changes_that_made_it() {
    let commands = [seek(8.0, on(400)), play(on(500)), seek(1.0, on(600))];
    let mut machine = given(rolling(), &commands);
    machine.command(seek(2.0, on(600)), frame(100)).unwrap();
    let counts = |transport: &Transport| {
        [0, 399, 400, 500, 599, 600].map(|at| transport.at(frame(at)).change_count())
    };
    assert_eq!(counts(machine.transport()), [0, 0, 1, 1, 1, 3]);
    assert_eq!(machine.advance(frame(700)).unwrap().change_count(), 3);
}

/// A change on the frame advanced to is not before it: the count before a frame is the same with the
/// change queued and with it applied, also where commands share a frame or a change came earlier.
#[test]
fn the_changes_before_a_frame_are_the_same_once_the_past_is_forgotten() {
    let commands = [
        seek(8.0, on(400)),
        play(on(500)),
        seek(1.0, on(600)),
        stop(StopMode::Pause, on(600)),
        seek(2.0, on(700)),
    ];
    let queued = given(rolling(), &commands);
    let counts = |transport: &Transport, now: u64| -> Vec<u64> {
        (now..=701)
            .map(|at| transport.changes_before(frame(at)))
            .collect()
    };
    let want = counts(queued.transport(), 0);
    for (at, count) in [
        (0, 0),
        (400, 0),
        (401, 1),
        (600, 1),
        (601, 3),
        (700, 3),
        (701, 4),
    ] {
        assert_eq!(want[at], count, "before {at}");
    }
    for now in [399, 400, 401, 599, 600, 601, 700, 701] {
        let mut machine = queued.clone();
        machine.advance(frame(now));
        let got = counts(machine.transport(), now);
        assert_eq!(got, want[now as usize..], "advanced to {now}");
        // Again, a block at a time.
        let mut machine = queued.clone();
        for on in (0..=now).step_by(100).chain([now]) {
            machine.advance(frame(on));
        }
        let got = counts(machine.transport(), now);
        assert_eq!(got, want[now as usize..], "advanced by blocks to {now}");
    }
}

/// A change on frame 0 is not before it.
#[test]
fn nothing_is_before_the_first_frame() {
    let mut machine = still();
    machine.command(play(At::NextBlock), frame(0)).unwrap();
    machine.advance(frame(0)).unwrap();
    let counts = [0, 1].map(|at| machine.transport().changes_before(frame(at)));
    assert_eq!(counts, [0, 1]);
}

/// The pieces cover the span, each under the transport `at` gives on all its frames, and a full
/// queue inside one span allocates nothing.
#[test]
fn a_span_is_cut_at_each_queued_change() {
    let mut machine = rolling();
    for k in 0..Machine::CAPACITY as u64 {
        machine
            .command(seek(k as f64, on(100 + 3 * k)), frame(0))
            .unwrap();
    }
    let transport = machine.transport();
    let end = 100 + 3 * Machine::CAPACITY as u64;
    for span in [0..end, 100..101, 101..160, 99..100, end..end + 9, 7..7] {
        let (mut next, mut pieces) = (span.start, 0);
        assert_no_alloc(|| {
            for (piece, now) in transport.spans(frame(span.start)..frame(span.end)) {
                assert!(piece.start.get() == next && piece.end > piece.start);
                for on in piece.start.get()..piece.end.get() {
                    assert!(core::ptr::eq(now, transport.at(frame(on))));
                }
                next = piece.end.get();
                pieces += 1;
            }
        });
        assert_eq!(next, span.end);
        let cuts = (0..Machine::CAPACITY as u64)
            .map(|k| 100 + 3 * k)
            .filter(|cut| *cut > span.start && *cut < span.end);
        assert_eq!(pieces, cuts.count() + usize::from(!span.is_empty()));
    }
}

/// The commands of one frame apply in the order given, and are one change.
#[test]
fn commands_on_one_frame_are_one_change_in_the_order_given() {
    let stopped = |to| Playback::Stopped { beat: beat(to) };
    let plays = |from| Playback::Playing {
        since: frame(500),
        from: beat(from),
    };
    let at = on(500);
    for (machine, commands, want) in [
        (
            rolling(),
            [seek(8.0, at), stop(StopMode::Stop, at)],
            stopped(0.0),
        ),
        (
            rolling(),
            [seek(8.0, at), stop(StopMode::Pause, at)],
            stopped(8.0),
        ),
        (
            rolling(),
            [stop(StopMode::Stop, at), seek(8.0, at)],
            stopped(8.0),
        ),
        (still(), [play(at), seek(8.0, at)], plays(8.0)),
        (still(), [seek(8.0, at), play(at)], plays(8.0)),
    ] {
        let machine = given(machine, &commands);
        let transport = machine.transport();
        assert_eq!(changes(transport), [500], "{commands:?}");
        let after = transport.at(frame(500));
        assert_eq!(after.playback(), want, "{commands:?}");
        assert_eq!(after.change_count(), 2, "{commands:?}");
    }
}

/// A command that a change makes due on the frame of that change is of the same change, and a span
/// cut there has no empty piece.
#[test]
fn what_a_change_makes_due_on_its_frame_is_of_it() {
    let commands = [play(on(500)), seek(8.0, At::Beat(beat(0.0)))];
    let machine = given(still(), &commands);
    let transport = machine.transport();
    assert_eq!(changes(transport), [500]);
    assert_eq!(transport.at(frame(500)).change_count(), 2);
    assert_eq!(
        transport.at(frame(500)).position_at(frame(500)).beat,
        beat(8.0)
    );
    let pieces: Vec<_> = transport
        .spans(frame(0)..frame(1_000))
        .map(|(span, _)| span)
        .collect();
    assert_eq!(pieces, [frame(0)..frame(500), frame(500)..frame(1_000)]);
}
