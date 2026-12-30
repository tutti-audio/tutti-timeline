//! `Transport::revision`: one number for one edit of the song.

use crate::common::*;
use bytemuck::Zeroable;
use std::collections::HashSet;
use tutti_timeline::{
    At, Command, HostPosition, HostTransport, Machine, Playback, Revision, StopMode, Transport,
};
use tutti_units::{Frame, Samples};

fn machine() -> Machine {
    Machine::new(stopped(tempo(120.0)))
}

fn revision(machine: &Machine) -> Revision {
    machine.transport().revision().expect("a whole song")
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

#[test]
fn each_edit_of_the_song_makes_a_number_not_used_before() {
    let mut machine = machine();
    let mut seen = HashSet::from([revision(&machine)]);
    let commands = [
        play(At::Frame(frame(600))),
        seek(8.0, At::Frame(frame(900))),
        seek(8.0, At::NextBlock),
        Command::Tempo {
            map: tempo(90.0),
            at: At::Frame(frame(2_000)),
        },
        pause(At::Frame(frame(3_000))),
    ];
    for command in commands {
        machine.command(command.clone(), frame(0)).unwrap();
        assert!(seen.insert(revision(&machine)), "{command:?}");
    }
    // Taking a waiting command back is an edit, though the song then reads as it did before.
    let _ = machine.cancel_if(frame(0), |_, command| {
        matches!(command, Command::Stop { .. })
    });
    assert!(seen.insert(revision(&machine)));
    machine.postpone(frame(100), frame(5_000));
    assert!(seen.insert(revision(&machine)));
}

#[test]
fn a_command_that_comes_due_or_changes_nothing_keeps_the_number() {
    let mut machine = machine();
    machine
        .command(play(At::Frame(frame(100))), frame(0))
        .unwrap();
    let queued = revision(&machine);
    machine.advance(frame(100)).expect("it comes due");
    assert_eq!(revision(&machine), queued);
    // A play while it plays changes nothing.
    machine.command(play(At::NextBlock), frame(200)).unwrap();
    assert_eq!(revision(&machine), queued);
    machine.advance(frame(200));
    assert_eq!(revision(&machine), queued);
    // Nor does postponing where nothing waits.
    machine.postpone(frame(200), frame(900));
    assert_eq!(revision(&machine), queued);
}

#[test]
fn every_queued_snapshot_has_the_number_of_the_one_it_is_in() {
    let mut machine = machine();
    for (command, on) in [
        (play(At::Frame(frame(100))), 100),
        (seek(4.0, At::Frame(frame(200))), 200),
        (pause(At::Frame(frame(300))), 300),
    ] {
        machine.command(command, frame(0)).unwrap();
        let transport = machine.transport();
        assert_eq!(transport.at(frame(on)).revision(), transport.revision());
    }
    let transport = machine.transport();
    let mut next = transport.next_change();
    let mut queued = 0;
    while let Some((_, change)) = next {
        assert_eq!(change.revision(), transport.revision());
        queued += 1;
        next = change.next_change();
    }
    assert_eq!(queued, 3);
}

#[test]
fn a_cut_that_leaves_something_out_has_no_number() {
    let mut machine = machine();
    machine
        .command(play(At::Frame(frame(100))), frame(0))
        .unwrap();
    machine
        .command(pause(At::Frame(frame(300))), frame(0))
        .unwrap();
    let whole = machine.transport();
    let cut = whole.until(frame(200));
    assert_eq!(cut.revision(), None);
    assert_eq!(cut.at(frame(200)).revision(), None);
    assert_eq!(whole.until(frame(0)).revision(), None);
    // Nothing left out: the whole song still.
    assert_eq!(whole.until(frame(301)).revision(), whole.revision());
}

#[test]
fn every_transport_built_has_a_number_of_its_own() {
    let built = || stopped(tempo(120.0));
    let playing = |from| Playback::Playing {
        since: Frame::ZERO,
        from: beat(from),
    };
    let one = built();
    let variants = [
        one.clone(),
        built(),
        one.clone().with_playback(playing(0.0)).unwrap(),
        one.clone().with_playback(playing(4.0)).unwrap(),
        one.clone().with_loop(Some(region(0.0, 4.0))).unwrap(),
    ];
    let numbers: HashSet<_> = variants.iter().map(|built| built.revision()).collect();
    assert_eq!(numbers.len(), variants.len(), "{numbers:?}");
    assert!(!numbers.contains(&None));
    // Nor is one of them the number that a new machine or a new host starts with.
    let host = HostTransport::new(RATE, BLOCK);
    assert!(!numbers.contains(&host.transport().revision()));
    assert!(!numbers.contains(&machine().transport().revision()));
}

#[test]
fn a_builder_that_changes_nothing_keeps_the_number() {
    let playing = Playback::Playing {
        since: Frame::ZERO,
        from: beat(0.0),
    };
    let looped = Some(region(0.0, 4.0));
    let one = stopped(tempo(120.0))
        .with_playback(playing)
        .unwrap()
        .with_loop(looped)
        .unwrap();
    let again = one.clone().with_playback(playing).unwrap();
    assert_eq!(again.revision(), one.revision());
    let again = again.with_loop(looped).unwrap();
    assert_eq!(again.revision(), one.revision());

    let machine = machine();
    let still = machine.transport().clone().with_loop(None).unwrap();
    assert_eq!(still.revision(), machine.transport().revision());
}

#[test]
fn a_builder_that_drops_a_queued_change_makes_a_new_number() {
    let mut machine = machine();
    machine
        .command(play(At::Frame(frame(100))), frame(0))
        .unwrap();
    let queued = machine.transport().clone();
    let built = queued.clone().with_loop(None).unwrap();
    assert!(built.revision().is_some());
    assert_ne!(built.revision(), queued.revision());
}

#[test]
fn a_song_kept_apart_from_the_snapshot_has_no_number() {
    let mut machine = machine();
    machine.set_history_length(Samples::new(10_000));
    let id = machine
        .command(play(At::Frame(frame(100))), frame(0))
        .unwrap()
        .id;
    let step = machine.command_step(id).unwrap();
    assert_eq!(step.transport.revision(), None);
    machine.advance(frame(100));
    let before = machine.transport_at(frame(50)).unwrap();
    assert_eq!(before.revision(), None);
    let now = machine.transport_at(frame(100)).unwrap();
    assert_eq!(now.revision(), machine.transport().revision());
}

#[test]
fn equality_does_not_compare_numbers() {
    let mut machine = machine();
    let fresh = machine.transport().clone();
    machine
        .command(play(At::Frame(frame(600))), frame(0))
        .unwrap();
    let _ = machine.cancel_if(frame(0), |_, _| true);
    assert_ne!(machine.transport().revision(), fresh.revision());
    assert_eq!(machine.transport(), &fresh);
}

#[test]
fn a_new_machine_numbers_a_cut_snapshot_it_starts_from() {
    let mut given = machine();
    given
        .command(play(At::Frame(frame(600))), frame(0))
        .unwrap();
    let cut: Transport = given.transport().until(frame(100));
    assert_eq!(cut.revision(), None);
    assert!(Machine::new(cut).transport().revision().is_some());
}

#[test]
fn a_host_and_its_readers_number_the_same_songs_alike() {
    let new = || HostTransport::new(RATE, BLOCK);
    let (mut host, mut reader) = (new(), new());
    let position = |playing, value| HostPosition {
        playing,
        tempo: Some(bpm(value)),
        ..HostPosition::default()
    };
    let number = |host: &HostTransport| host.transport().revision().expect("a whole song");
    let fresh = number(&host);
    reader.restore(&host.snapshot());
    assert_eq!(number(&reader), fresh);
    assert_ne!(number(&new()), fresh, "another host is another song");

    assert!(host.update(frame(0), position(true, 96.0)));
    let rolling = number(&host);
    assert_ne!(rolling, fresh);
    reader.restore(&host.snapshot());
    assert_eq!(number(&reader), rolling);
    assert_eq!(number(&host.clone()), rolling);

    // A block that says nothing new keeps the number.
    let mut at = BLOCK.get() as u64;
    let beat = host.transport().position_at(frame(at)).beat;
    let same = HostPosition {
        beat: Some(beat),
        ..position(true, 96.0)
    };
    assert!(!host.update(frame(at), same));
    assert_eq!(number(&host), rolling);

    at += BLOCK.get() as u64;
    assert!(host.update(frame(at), position(true, 130.0)));
    assert_ne!(number(&host), rolling);
}

#[test]
fn two_machines_never_give_one_number_to_two_songs() {
    let built = stopped(tempo(120.0));
    let (mut one, mut other) = (Machine::new(built.clone()), Machine::new(built));
    assert_ne!(revision(&one), revision(&other));
    for edit in 1..8 {
        one.command(seek(f64::from(edit), At::NextBlock), frame(0))
            .unwrap();
        other
            .command(seek(f64::from(edit) + 0.5, At::NextBlock), frame(0))
            .unwrap();
        assert_ne!(revision(&one), revision(&other), "after {edit} changes");
    }
}

#[test]
fn a_clone_of_a_machine_keeps_the_number_until_either_changes() {
    let mut one = machine();
    let mut other = one.clone();
    assert_eq!(revision(&one), revision(&other));
    one.command(seek(1.0, At::NextBlock), frame(0)).unwrap();
    other.command(seek(2.0, At::NextBlock), frame(0)).unwrap();
    assert_ne!(revision(&one), revision(&other));
}

#[test]
fn a_zeroed_snapshot_has_no_number() {
    let mut host = HostTransport::new(RATE, BLOCK);
    host.restore(&Zeroable::zeroed());
    assert_eq!(host.transport().revision(), None, "nothing was published");
    assert_eq!(host.clone().transport().revision(), None);
    host.update(frame(0), HostPosition::default());
    assert!(
        host.transport().revision().is_some(),
        "the host was heard of"
    );
}
