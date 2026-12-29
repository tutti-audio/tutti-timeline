//! The passes a tracker finds through a range of beats. 24 000 frames are a beat.

use crate::common::{beat, frame, playing, region, stopped, tempo};
use assert_no_alloc::assert_no_alloc;
use core::ops::RangeBounds;
use tutti_timeline::{At, BeatRangeTracker, Command, Machine, Pass, PassEnd, StopMode, Transport};
use tutti_units::{Beat, Frame};

const BEAT: u64 = 24_000;

fn song(since: u64, from: f64) -> Transport {
    playing(stopped(tempo(120.0)), since, from)
}

fn looping(from: f64, start: f64, end: f64) -> Transport {
    song(0, from).with_loop(Some(region(start, end))).unwrap()
}

fn began(on: u64) -> Pass {
    Pass::Began { frame: frame(on) }
}

fn ended(on: u64, end: PassEnd) -> Pass {
    Pass::Ended {
        frame: frame(on),
        end,
    }
}

/// Follows `transport` up to `end`, in blocks of `block` frames.
fn follow(beats: impl RangeBounds<Beat>, transport: &Transport, end: u64, block: u64) -> Vec<Pass> {
    let mut tracker = BeatRangeTracker::new(beats).unwrap();
    let mut passes = Vec::new();
    let mut from = 0;
    while from < end {
        let to = end.min(from + block);
        passes.extend(tracker.follow(transport, frame(from)..frame(to)));
        from = to;
    }
    passes
}

/// The same passes, in one span and in blocks of every size that cuts a beat unevenly.
#[track_caller]
fn assert_passes(
    beats: impl RangeBounds<Beat> + Clone,
    transport: &Transport,
    end: u64,
    expected: &[Pass],
) {
    for block in [end, BEAT, 4_800, 512, 511] {
        let passes = follow(beats.clone(), transport, end, block);
        assert_eq!(passes, expected, "in blocks of {block}");
    }
}

#[test]
fn a_range_that_is_none_is_refused() {
    for (start, end) in [
        (2.0, 2.0),
        (3.0, 2.0),
        (f64::NAN, 2.0),
        (0.0, f64::INFINITY),
    ] {
        assert!(BeatRangeTracker::new(beat(start)..beat(end)).is_none());
    }
    let open = BeatRangeTracker::new(..beat(2.0)).unwrap();
    assert_eq!((open.start(), open.end()), (None, Some(beat(2.0))));
}

#[test]
fn a_pass_goes_from_the_start_beat_to_the_end_beat() {
    assert_passes(
        beat(1.0)..beat(3.0),
        &song(0, 0.0),
        5 * BEAT,
        &[began(BEAT), ended(3 * BEAT, PassEnd::Reached)],
    );
}

#[test]
fn a_song_already_past_the_start_begins_no_pass() {
    assert_passes(beat(1.0)..beat(3.0), &song(0, 2.0), 5 * BEAT, &[]);
}

#[test]
fn without_a_start_it_begins_at_once_and_without_an_end_it_goes_on() {
    assert_passes(
        ..beat(3.0),
        &song(0, 1.0),
        5 * BEAT,
        &[began(0), ended(2 * BEAT, PassEnd::Reached)],
    );
    assert_passes(beat(1.0).., &song(0, 0.0), 5 * BEAT, &[began(BEAT)]);
    assert_passes(..beat(3.0), &song(0, 3.0), 5 * BEAT, &[]);
}

#[test]
fn each_lap_of_a_loop_is_a_pass() {
    let laps = [
        began(0),
        ended(2 * BEAT, PassEnd::Looped),
        began(2 * BEAT),
        ended(4 * BEAT, PassEnd::Looped),
        began(4 * BEAT),
    ];
    // The range is longer than the loop, so only the loop ends a pass.
    assert_passes(
        beat(0.0)..beat(8.0),
        &looping(0.0, 0.0, 2.0),
        5 * BEAT,
        &laps,
    );
    assert_passes(.., &looping(0.0, 0.0, 2.0), 5 * BEAT, &laps);
}

#[test]
fn a_range_that_is_the_loop_reaches_its_end_on_each_lap() {
    assert_passes(
        beat(0.0)..beat(2.0),
        &looping(0.0, 0.0, 2.0),
        5 * BEAT,
        &[
            began(0),
            ended(2 * BEAT, PassEnd::Reached),
            began(2 * BEAT),
            ended(4 * BEAT, PassEnd::Reached),
            began(4 * BEAT),
        ],
    );
}

#[test]
fn an_end_in_the_last_frame_of_a_loop_is_reached() {
    let passes = follow(
        beat(0.0)..beat(1.999_999),
        &looping(0.0, 0.0, 2.0),
        3 * BEAT,
        511,
    );
    assert_eq!(passes[1], ended(2 * BEAT, PassEnd::Reached));
}

#[test]
fn a_later_lap_that_lands_past_the_start_is_a_pass_too() {
    assert_passes(
        beat(0.0)..beat(3.0),
        &looping(0.0, 1.0, 2.0),
        4 * BEAT,
        &[
            began(0),
            ended(2 * BEAT, PassEnd::Looped),
            began(2 * BEAT),
            ended(3 * BEAT, PassEnd::Looped),
            began(3 * BEAT),
        ],
    );
}

#[test]
fn the_first_pass_needs_the_start_even_in_a_loop() {
    // The loop never goes back as far as the start.
    assert_passes(beat(1.0)..beat(8.0), &looping(3.0, 2.0, 4.0), 5 * BEAT, &[]);
}

#[test]
fn a_loop_past_the_end_gives_one_pass_a_lap() {
    assert_passes(
        beat(1.0)..beat(2.0),
        &looping(0.0, 0.0, 4.0),
        6 * BEAT,
        &[
            began(BEAT),
            ended(2 * BEAT, PassEnd::Reached),
            began(5 * BEAT),
            ended(6 * BEAT, PassEnd::Reached),
        ],
    );
}

#[test]
fn a_range_shorter_than_a_frame_still_takes_one() {
    let passes = follow(
        beat(1.0)..beat(1.000_000_1),
        &song(0, 0.0),
        2 * BEAT,
        2 * BEAT,
    );
    assert_eq!(passes, [began(BEAT), ended(BEAT + 1, PassEnd::Reached)]);
}

/// Advances a machine playing from beat 0 through `commands`, then follows it.
fn with(commands: &[Command], beats: impl RangeBounds<Beat> + Clone, end: u64) -> Vec<Pass> {
    let mut machine = Machine::new(song(0, 0.0));
    for command in commands {
        let _ = machine.command(command.clone(), Frame::ZERO).unwrap();
    }
    let queued = follow(beats.clone(), machine.transport(), end, 511);
    // What is queued is followed as what has been applied and kept.
    machine.set_history_length(tutti_units::Samples::new(end as usize));
    machine.advance(frame(end));
    let mut tracker = BeatRangeTracker::new(beats).unwrap();
    let mut past = Vec::new();
    for (span, transport) in machine.spans(Frame::ZERO..frame(end)) {
        past.extend(tracker.follow(transport, span));
    }
    assert_eq!(past, queued);
    queued
}

fn stop(on: u64) -> Command {
    let at = At::Frame(frame(on));
    Command::Stop {
        at,
        mode: StopMode::Pause,
    }
}

fn seek(to: f64, on: u64) -> Command {
    Command::Seek {
        to: beat(to),
        at: At::Frame(frame(on)),
    }
}

#[test]
fn a_stop_ends_a_pass() {
    let passes = with(&[stop(2 * BEAT)], beat(1.0)..beat(3.0), 5 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(2 * BEAT, PassEnd::Stopped)]);
}

#[test]
fn a_stop_on_the_end_beat_reaches_it() {
    let passes = with(&[stop(3 * BEAT)], beat(1.0)..beat(3.0), 5 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(3 * BEAT, PassEnd::Reached)]);
}

#[test]
fn a_seek_ends_a_pass_and_one_to_the_start_begins_one() {
    let passes = with(&[seek(1.0, 2 * BEAT)], beat(1.0)..beat(4.0), 4 * BEAT);
    assert_eq!(
        passes,
        [
            began(BEAT),
            ended(2 * BEAT, PassEnd::Moved),
            began(2 * BEAT),
        ]
    );
    // One into the middle of the range begins none.
    let passes = with(&[seek(2.0, 2 * BEAT)], beat(1.0)..beat(4.0), 4 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(2 * BEAT, PassEnd::Moved)]);
}

#[test]
fn a_seek_on_the_frame_of_the_start_beat_leads_past_it() {
    let passes = with(&[seek(2.0, BEAT)], beat(1.0)..beat(4.0), 4 * BEAT);
    assert_eq!(passes, []);
}

#[test]
fn a_change_of_tempo_on_the_first_or_last_beat_does_not_hide_it() {
    let change = |on| Command::Tempo {
        map: tempo(60.0),
        at: At::Frame(frame(on)),
    };
    let passes = with(&[change(BEAT)], beat(1.0)..beat(3.0), 8 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(5 * BEAT, PassEnd::Reached)]);
    let passes = with(&[change(3 * BEAT)], beat(1.0)..beat(3.0), 8 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(3 * BEAT, PassEnd::Reached)]);
}

#[test]
fn what_is_not_read_is_followed_all_the_same() {
    let transport = song(0, 0.0);
    let mut tracker = BeatRangeTracker::new(beat(1.0)..beat(3.0)).unwrap();
    drop(tracker.follow(&transport, Frame::ZERO..frame(2 * BEAT)));
    assert!(tracker.is_inside());
    let passes: Vec<_> = tracker
        .follow(&transport, frame(2 * BEAT)..frame(4 * BEAT))
        .collect();
    assert_eq!(passes, [ended(3 * BEAT, PassEnd::Reached)]);
    assert!(!tracker.is_inside());
}

#[test]
fn following_does_not_allocate() {
    let transport = looping(0.0, 0.0, 2.0);
    let mut tracker = BeatRangeTracker::new(beat(0.0)..beat(1.0)).unwrap();
    let passes = assert_no_alloc(|| {
        tracker
            .follow(&transport, Frame::ZERO..frame(6 * BEAT))
            .count()
    });
    assert_eq!(passes, 6);
}

#[test]
fn a_change_of_tempo_inside_a_range_moves_its_end() {
    let slower = Command::Tempo {
        map: tempo(60.0),
        at: At::Frame(frame(2 * BEAT)),
    };
    let passes = with(&[slower], beat(1.0)..beat(3.0), 8 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(4 * BEAT, PassEnd::Reached)]);
}

#[test]
fn without_a_start_it_waits_until_the_song_is_before_the_end() {
    let passes = with(&[seek(0.0, 3 * BEAT)], ..beat(2.0), 6 * BEAT);
    assert_eq!(
        passes,
        [
            began(0),
            ended(2 * BEAT, PassEnd::Reached),
            began(3 * BEAT),
            ended(5 * BEAT, PassEnd::Reached),
        ]
    );
}

#[test]
fn an_open_range_is_from_play_to_stop() {
    let play = Command::Play {
        at: At::Frame(frame(2 * BEAT)),
    };
    let commands = [stop(BEAT), play, stop(3 * BEAT)];
    let passes = with(&commands, .., 5 * BEAT);
    assert_eq!(
        passes,
        [
            began(0),
            ended(BEAT, PassEnd::Stopped),
            began(2 * BEAT),
            ended(3 * BEAT, PassEnd::Stopped),
        ]
    );
}

#[test]
fn a_seek_back_to_the_start_begins_another_pass() {
    let passes = with(&[seek(1.0, 3 * BEAT)], beat(1.0)..beat(2.0), 5 * BEAT);
    assert_eq!(
        passes,
        [
            began(BEAT),
            ended(2 * BEAT, PassEnd::Reached),
            began(3 * BEAT),
            ended(4 * BEAT, PassEnd::Reached),
        ]
    );
}

#[test]
fn a_seek_on_the_frame_of_the_end_beat_comes_after_it() {
    let passes = with(&[seek(0.0, 3 * BEAT)], beat(1.0)..beat(3.0), 3 * BEAT + 1);
    assert_eq!(passes, [began(BEAT), ended(3 * BEAT, PassEnd::Reached)]);
}

/// A beat is mostly between two frames.
const UNEVEN: [f64; 5] = [123.456, 140.0, 171.3, 999.0, 61.7];

#[test]
fn a_change_on_the_frame_of_a_beat_between_two_frames_does_not_hide_it() {
    for value in UNEVEN {
        let song = playing(stopped(tempo(value)), 0, 0.0);
        let on = song.next_frame_at(beat(1.0), Frame::ZERO).unwrap().get();
        let mut machine = Machine::new(song);
        let slower = Command::Tempo {
            map: tempo(60.0),
            at: At::Frame(frame(on)),
        };
        let _ = machine.command(slower, Frame::ZERO).unwrap();
        let passes = follow(beat(1.0).., machine.transport(), on + BEAT, 511);
        assert_eq!(passes, [began(on)], "at {value} BPM");
        let passes = follow(..beat(1.0), machine.transport(), on + BEAT, 511);
        assert_eq!(
            passes,
            [began(0), ended(on, PassEnd::Reached)],
            "at {value} BPM"
        );
    }
}

#[test]
fn the_frame_that_reaches_the_end_begins_no_pass() {
    for value in UNEVEN {
        let song = playing(stopped(tempo(value)), 0, 0.0);
        for end in 1..40 {
            let end = beat(f64::from(end) * 0.3);
            let on = song.next_frame_at(end, Frame::ZERO).unwrap().get();
            let passes = follow(..end, &song, on + BEAT, 511);
            assert_eq!(
                passes,
                [began(0), ended(on, PassEnd::Reached)],
                "to beat {} at {value} BPM",
                end.get()
            );
        }
    }
}

/// Cases where the end of the range is on the frame the pass begins on, or before it.
#[test]
fn a_pass_takes_one_frame_though_its_end_is_reached_on_its_first() {
    for (start, end, on) in [(0.99999, 1.0, BEAT), (1.00001, 1.00002, BEAT + 1)] {
        assert_passes(
            beat(start)..beat(end),
            &song(0, 0.0),
            2 * BEAT,
            &[began(on), ended(on + 1, PassEnd::Reached)],
        );
    }
    // Stopped on that one frame, it has still reached its end.
    let passes = with(&[stop(BEAT + 1)], beat(0.99999)..beat(1.0), 2 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(BEAT + 1, PassEnd::Reached)]);
}

#[test]
fn a_change_of_loop_on_the_frame_of_a_wrap_is_judged_by_the_loop_that_wrapped() {
    let change = |loop_to: Option<(f64, f64)>| Command::Loop {
        region: loop_to.map(|(start, end)| region(start, end)),
        at: At::NextBar,
    };
    let cases = [
        // Only beat 4 of the range was played.
        (
            change(Some((0.0, 8.0))),
            beat(0.0)..beat(8.0),
            PassEnd::Looped,
        ),
        // The whole range was.
        (change(None), beat(0.0)..beat(4.0), PassEnd::Reached),
    ];
    for (command, beats, end) in cases {
        let mut machine = Machine::new(looping(0.0, 0.0, 4.0));
        let _ = machine.command(command, frame(1)).unwrap();
        let passes = follow(beats, machine.transport(), 5 * BEAT, 511);
        assert_eq!(passes[..2], [began(0), ended(4 * BEAT, end)]);
    }
}

#[test]
fn a_seek_onto_the_end_beat_moves_the_song_there() {
    let passes = with(&[seek(3.0, 36_000)], beat(1.0)..beat(3.0), 3 * BEAT);
    assert_eq!(passes, [began(BEAT), ended(36_000, PassEnd::Moved)]);
}

#[test]
fn frames_that_do_not_follow_on_end_the_pass() {
    let transport = song(0, 0.0);
    let mut tracker = BeatRangeTracker::new(beat(1.0)..beat(8.0)).unwrap();
    let mut over = |from: u64, to: u64| -> Vec<Pass> {
        tracker.follow(&transport, frame(from)..frame(to)).collect()
    };
    assert_eq!(over(0, 2 * BEAT), [began(BEAT)]);
    // An empty span says nothing of where the next one starts.
    assert_eq!(over(3 * BEAT, 3 * BEAT), []);
    assert_eq!(over(5 * BEAT, 6 * BEAT), [ended(2 * BEAT, PassEnd::Missed)]);
    assert_eq!(over(6 * BEAT, 9 * BEAT), []);
}

#[test]
fn what_a_history_forgot_ends_the_pass() {
    let mut machine = Machine::new(song(0, 0.0));
    machine.set_history_length(tutti_units::Samples::new(BEAT as usize));
    let mut tracker = BeatRangeTracker::new(..).unwrap();
    let mut passes = Vec::new();
    for end in [BEAT, 10 * BEAT] {
        machine.advance(frame(end));
        let from = if end == BEAT { 0 } else { BEAT };
        for (span, transport) in machine.spans(frame(from)..frame(end)) {
            passes.extend(tracker.follow(transport, span));
        }
    }
    assert_eq!(
        passes,
        [began(0), ended(BEAT, PassEnd::Missed), began(9 * BEAT)]
    );
}

#[test]
fn a_tracker_that_is_reset_starts_over() {
    let transport = song(0, 0.0);
    let mut tracker = BeatRangeTracker::new(beat(1.0)..beat(3.0)).unwrap();
    let first: Vec<_> = tracker
        .follow(&transport, Frame::ZERO..frame(2 * BEAT))
        .collect();
    tracker.reset();
    assert!(!tracker.is_inside());
    assert_eq!(
        (tracker.start(), tracker.end()),
        (Some(beat(1.0)), Some(beat(3.0)))
    );
    let again: Vec<_> = tracker
        .follow(&transport, Frame::ZERO..frame(2 * BEAT))
        .collect();
    assert_eq!(first, again);
}

/// How a loop recording normally ends: something is queued for the bar the loop wraps on.
#[test]
fn what_is_queued_for_the_frame_of_a_wrap_does_not_hide_a_completed_lap() {
    let bar = At::NextBar;
    let commands = [
        Command::Stop {
            at: bar,
            mode: StopMode::Stop,
        },
        Command::Stop {
            at: bar,
            mode: StopMode::Pause,
        },
        Command::Seek {
            to: beat(1.0),
            at: bar,
        },
    ];
    for command in commands {
        let mut machine = Machine::new(looping(0.0, 0.0, 4.0));
        let _ = machine.command(command.clone(), frame(1)).unwrap();
        for block in [511, 4 * BEAT, 5 * BEAT] {
            let passes = follow(beat(0.0)..beat(4.0), machine.transport(), 5 * BEAT, block);
            assert_eq!(
                passes[..2],
                [began(0), ended(4 * BEAT, PassEnd::Reached)],
                "{command:?} in blocks of {block}"
            );
        }
    }
}

#[test]
fn after_a_gap_a_seek_into_the_range_begins_no_pass() {
    let mut machine = Machine::new(looping(0.0, 0.0, 4.0));
    let _ = machine.command(seek(2.0, 60_000), Frame::ZERO).unwrap();
    let mut tracker = BeatRangeTracker::new(beat(1.0)..beat(3.0)).unwrap();
    let mut passes: Vec<_> = tracker
        .follow(machine.transport(), Frame::ZERO..frame(30_000))
        .collect();
    passes.extend(tracker.follow(machine.transport(), frame(60_000)..frame(65_000)));
    assert_eq!(passes, [began(BEAT), ended(30_000, PassEnd::Missed)]);
}

#[test]
fn a_reset_forgets_that_there_was_a_pass() {
    // The loop goes back to beat 2, past the start of the range.
    let transport = looping(0.0, 2.0, 3.0);
    let mut tracker = BeatRangeTracker::new(beat(1.0)..beat(8.0)).unwrap();
    drop(tracker.follow(&transport, Frame::ZERO..frame(2 * BEAT)));
    tracker.reset();
    let passes: Vec<_> = tracker
        .follow(&transport, frame(3 * BEAT)..frame(5 * BEAT))
        .collect();
    assert_eq!(passes, []);
}

/// The loop is 24000.24 frames and the range ends 0.12 frames before it does, so playing gets to the
/// end on the frame of the wrap, where the next lap is already in the range.
#[test]
fn an_end_in_the_last_frame_of_a_loop_does_not_end_the_next_lap() {
    let laps = [
        began(0),
        ended(24_001, PassEnd::Reached),
        began(24_001),
        ended(48_001, PassEnd::Reached),
        began(48_001),
    ];
    let song = looping(0.0, 0.0, 1.000_01);
    assert_passes(..beat(1.000_005), &song, 60_000, &laps);
    assert_passes(beat(0.0)..beat(1.000_005), &song, 60_000, &laps);
}

/// The range starts 0.2 frames before the loop ends, so each wrap comes before a frame of it. A
/// lap from beat 0 is no pass through a range that starts after beat 1.
#[test]
fn a_start_in_the_last_frame_of_a_loop_is_never_reached() {
    let song = looping(0.0, 0.0, 1.000_01);
    assert_passes(beat(1.000_002)..beat(5.0), &song, 60_000, &[]);
    assert_passes(beat(1.000_002)..beat(1.000_005), &song, 60_000, &[]);
    assert_passes(beat(1.000_002).., &song, 60_000, &[]);
}

/// Each way to land on a beat one rounding step after the range starts: a wrap, a seek while
/// playing and a play. No frame falls between the two, so the song is at the start.
#[test]
fn a_landing_a_rounding_step_after_the_start_is_on_it() {
    let near = 4.0_f64.next_up();
    let lap = 4 * BEAT;
    let later = [
        began(3 * BEAT),
        ended(3 * BEAT + lap, PassEnd::Reached),
        began(3 * BEAT + lap),
    ];
    let wraps = looping(5.0, near, 8.0);
    assert_passes(beat(4.0)..beat(8.0), &wraps, 3 * BEAT + lap + 10, &later);

    let plays = song(100, near);
    assert_passes(beat(4.0)..beat(8.0), &plays, 1_000, &[began(100)]);

    let mut machine = Machine::new(song(0, 0.0));
    let at = At::Frame(frame(700));
    let to = beat(near);
    machine.command(Command::Seek { to, at }, frame(0)).unwrap();
    assert_passes(
        beat(4.0)..beat(8.0),
        machine.transport(),
        2_000,
        &[began(700)],
    );
}

/// A lap that lands a rounding step before the start of the range has the whole range before it,
/// though the wrap itself comes from its end.
#[test]
fn a_landing_a_rounding_step_before_the_start_has_the_end_to_come() {
    let lap = 4 * BEAT;
    let laps = [
        began(3 * BEAT),
        ended(3 * BEAT + lap, PassEnd::Reached),
        began(3 * BEAT + lap),
    ];
    assert_passes(
        beat(4.0_f64.next_up())..beat(8.0),
        &looping(5.0, 4.0, 8.0_f64.next_up()),
        3 * BEAT + lap + 10,
        &laps,
    );
}

/// Two frames after the start, the song has passed it.
#[test]
fn a_landing_past_the_start_begins_no_first_pass() {
    let past = 4.0 + 2.0 / BEAT as f64;
    assert_passes(
        beat(4.0)..beat(8.0),
        &looping(5.0, past, 8.0),
        9 * BEAT,
        &[],
    );
    assert_passes(beat(4.0)..beat(8.0), &song(100, past), 1_000, &[]);
}
