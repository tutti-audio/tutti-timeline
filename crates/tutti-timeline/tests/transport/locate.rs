//! What a snapshot states of the queue, the locate count, and when to roll.

use crate::common::*;
use tutti_timeline::{
    At, Command, Locate, Locates, Machine, NoSuchClip, PendingJump, Roll, StopMode,
};
use tutti_units::Samples;

fn pending(at: f64, on: Option<u64>, rolls: bool) -> Option<PendingJump> {
    Some(PendingJump {
        beat: beat(at),
        frame: on.map(frame),
        rolls,
    })
}

/// Gives `command` at `now` and returns what the snapshot then states, checking that the
/// snapshot is returned exactly when the statement changed.
fn give(machine: &mut Machine, command: Command, now: u64) -> Option<PendingJump> {
    let before = machine.transport().pending_jump();
    let returned = machine
        .command(command, frame(now))
        .unwrap()
        .map(|transport| transport.pending_jump());
    let after = machine.transport().pending_jump();
    assert_eq!(returned, (before != after).then_some(after));
    after
}

fn advance(machine: &mut Machine, now: u64) -> Option<PendingJump> {
    machine
        .advance(frame(now))
        .expect("a change")
        .pending_jump()
}

fn play(at: At) -> Command {
    Command::Play { at }
}

fn seek(to: f64, at: At) -> Command {
    Command::Seek { to: beat(to), at }
}

fn stop(mode: StopMode, at: At) -> Command {
    Command::Stop { at, mode }
}

fn retempo(value: f64) -> Command {
    Command::Tempo {
        map: tempo(value),
        at: At::NextBlock,
    }
}

fn on(at: u64) -> At {
    At::Frame(frame(at))
}

fn rolling() -> Machine {
    Machine::new(playing(stopped(tempo(120.0)), 0, 0.0))
}

/// At 120 BPM a bar is 96 000 frames, at 60 BPM 192 000.
#[test]
fn a_queued_play_is_stated_and_follows_a_tempo_change() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let start = At::NextGrid(length(4.0));
    assert_eq!(
        give(&mut machine, play(start), 1_000),
        pending(0.0, Some(96_000), true)
    );
    machine.command(retempo(60.0), frame(1_000)).unwrap();
    assert_eq!(
        advance(&mut machine, 1_000),
        pending(0.0, Some(192_000), true)
    );
    assert_eq!(advance(&mut machine, 192_000), None);
}

/// From frame 0 at 120 BPM beat 4 is on frame 96 000. At 60 BPM from frame 24 000, on beat 1,
/// three more beats take 144 000 frames.
#[test]
fn a_queued_seek_is_stated_and_follows_a_tempo_change() {
    let mut machine = rolling();
    let at = At::Beat(beat(4.0));
    assert_eq!(
        give(&mut machine, seek(16.0, at), 0),
        pending(16.0, Some(96_000), true)
    );
    machine.command(retempo(60.0), frame(24_000)).unwrap();
    assert_eq!(
        advance(&mut machine, 24_000),
        pending(16.0, Some(168_000), true)
    );
    assert_eq!(advance(&mut machine, 168_000), None);
}

#[test]
fn a_seek_at_a_beat_while_stopped_has_a_target_and_no_frame() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let waiting = seek(8.0, At::Beat(beat(2.0)));
    assert_eq!(give(&mut machine, waiting, 0), pending(8.0, None, false));
    // One with a frame comes first, though given later.
    assert_eq!(
        give(&mut machine, play(on(500)), 0),
        pending(0.0, Some(500), true)
    );
    assert_eq!(advance(&mut machine, 500), pending(8.0, Some(48_500), true));
}

#[test]
fn the_earliest_start_or_seek_is_the_one_stated() {
    let mut machine = rolling();
    assert_eq!(
        give(&mut machine, seek(1.0, on(500)), 0),
        pending(1.0, Some(500), true)
    );
    assert_eq!(
        give(&mut machine, seek(2.0, on(300)), 0),
        pending(2.0, Some(300), true)
    );
    assert_eq!(
        give(&mut machine, seek(3.0, on(700)), 0),
        pending(2.0, Some(300), true)
    );
    assert_eq!(advance(&mut machine, 300), pending(1.0, Some(500), true));
    assert_eq!(advance(&mut machine, 500), pending(3.0, Some(700), true));
    assert_eq!(advance(&mut machine, 700), None);
}

/// A play starts from where the stops queued before it leave the position, and one that finds
/// the transport playing starts nothing. The play is given first and applies after the stop.
#[test]
fn a_queued_play_starts_where_the_stops_before_it_leave_the_position() {
    for (mode, to) in [
        (StopMode::Stop, 0.0),
        (StopMode::ReturnToStart, 2.0),
        (StopMode::Pause, 3.0),
    ] {
        // Playing from beat 2 on frame 0.
        let mut machine = Machine::new(stopped(tempo(120.0)));
        machine.command(seek(2.0, At::NextBlock), frame(0)).unwrap();
        machine.command(play(At::NextBlock), frame(0)).unwrap();
        machine.advance(frame(0)).unwrap();
        assert_eq!(give(&mut machine, play(on(48_000)), 100), None, "{mode:?}");
        assert_eq!(
            give(&mut machine, stop(mode, on(24_000)), 100),
            pending(to, Some(48_000), true),
            "{mode:?}"
        );
        // And it is where the play does start.
        assert_eq!(
            advance(&mut machine, 24_000),
            pending(to, Some(48_000), true)
        );
        let started = machine.advance(frame(48_000)).unwrap();
        assert_eq!(started.position_at(frame(48_000)).beat, beat(to));
    }
}

#[test]
fn a_new_machine_states_nothing_queued() {
    let mut machine = rolling();
    machine.command(seek(2.0, on(500)), frame(0)).unwrap();
    let snapshot = machine.transport().clone();
    assert_eq!(snapshot.pending_jump(), pending(2.0, Some(500), true));
    assert_eq!(Machine::new(snapshot).transport().pending_jump(), None);
}

#[test]
fn the_locate_count_rises_on_a_seek_and_a_moving_stop() {
    let mut machine = Machine::new(stopped(tempo(120.0)));
    let mut apply = |command: Command, now: u64| {
        machine.command(command, frame(now)).unwrap();
        match machine.advance(frame(now)) {
            Some(transport) => transport.locates().get(),
            None => machine.transport().locates().get(),
        }
    };
    let now = At::NextBlock;
    assert_eq!(apply(seek(4.0, now), 0), 1, "a seek while stopped");
    assert_eq!(apply(seek(4.0, now), 0), 2, "a seek to the same beat");
    assert_eq!(apply(play(now), 0), 2, "a play");
    let region = Some(region(4.0, 8.0));
    assert_eq!(apply(Command::Loop { region, at: now }, 10), 2);
    assert_eq!(apply(retempo(90.0), 20), 2);
    assert_eq!(apply(seek(5.0, now), 30), 3, "a seek while playing");
    assert_eq!(apply(stop(StopMode::Pause, now), 1_000), 3, "a pause");
    assert_eq!(apply(stop(StopMode::Stop, now), 1_000), 4, "a moving stop");
    assert_eq!(apply(stop(StopMode::Stop, now), 1_000), 4, "a still stop");

    // A loop wrap is a jump and no locate.
    let looped = playing(stopped(tempo(120.0)), 0, 0.0)
        .with_loop(Some(self::region(0.0, 1.0)))
        .unwrap();
    let mut machine = Machine::new(looped);
    machine.command(retempo(90.0), frame(100_000)).unwrap();
    let wrapped = machine.advance(frame(100_000)).unwrap();
    assert!(wrapped.position_at(frame(100_000)).jumps.get() > 0);
    assert_eq!(wrapped.locates(), Locates::new(0));
}

fn locate(clips: usize, bound: Option<usize>) -> Locate {
    Locate::new(
        Locates::new(3),
        beat(8.0),
        clips,
        frame(1_000),
        bound.map(Samples::new),
    )
}

#[test]
fn a_locate_rolls_when_the_last_clip_is_prepared() {
    let mut locate = locate(3, Some(500));
    let mine = Some(Locates::new(3));
    assert_eq!(
        (locate.count(), locate.target()),
        (Locates::new(3), beat(8.0))
    );
    for (clip, waiting) in [(2, 2), (0, 1), (0, 1)] {
        locate.report(clip, mine).unwrap();
        assert_eq!(locate.waiting(), waiting);
        assert_eq!(locate.poll(frame(1_001)), None);
    }
    // An earlier locate's count, or none, is not this one's.
    locate.report(1, Some(Locates::new(2))).unwrap();
    assert_eq!(locate.poll(frame(1_001)), None);
    locate.report(1, mine).unwrap();
    assert_eq!(locate.poll(frame(1_001)), Some(Roll::Ready));
    // A clip that has to prepare again is waited for again.
    locate.report(2, None).unwrap();
    assert_eq!(locate.waiting(), 1);
    assert_eq!(locate.poll(frame(1_001)), None);
    locate.report(2, mine).unwrap();
    assert_eq!(locate.poll(frame(5_000)), Some(Roll::Ready), "not late");
}

#[test]
fn a_locate_rolls_at_its_bound_and_says_so() {
    let mut bounded = locate(1, Some(500));
    assert_eq!(bounded.deadline(), Some(frame(1_500)));
    assert_eq!(bounded.poll(frame(1_499)), None);
    assert_eq!(bounded.poll(frame(1_500)), Some(Roll::BoundPassed));
    bounded.report(0, Some(Locates::new(3))).unwrap();
    assert_eq!(bounded.poll(frame(1_500)), Some(Roll::Ready));

    let unbounded = locate(1, None);
    assert_eq!(unbounded.deadline(), None);
    assert_eq!(unbounded.poll(frame(u64::MAX)), None);
}

#[test]
fn a_locate_with_nothing_to_wait_for_rolls_at_once_and_counts_no_other_clip() {
    assert_eq!(locate(0, None).poll(frame(1_000)), Some(Roll::Ready));
    let mut two = locate(2, None);
    assert_eq!(two.report(2, None), Err(NoSuchClip(2)));
    assert_eq!(two.waiting(), 2);
}
