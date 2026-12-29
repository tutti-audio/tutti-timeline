//! Random songs, against what advancing does and against a plain walk over every frame.
//!
//! The sample rate is 1 kHz, so at 120 BPM a beat is 500 frames and a walk is short.

use crate::common::{beat, bpm, length, meter, region};
use core::ops::Range;
use tutti_tempo::{TempoMap, TempoPoint};
use tutti_timeline::{
    At, BeatRangeTracker, Command, CommandResult, LoopRegion, Machine, Pass, PassEnd, Playback,
    StopMode, Transport,
};
use tutti_units::{Beat, Frame, SampleRate, Samples};

const SONGS: u64 = 700;
const FRAMES: u64 = 6_000;
const BLOCK: u64 = 64;

/// A generator of numbers that are the same on every run (xorshift).
pub(crate) struct Random(u64);

impl Random {
    pub(crate) fn new(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub(crate) fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }

    /// A beat that is often one that loops and ranges share.
    fn beat(&mut self) -> f64 {
        match self.below(4) {
            0 => self.below(8_000) as f64 / 1_000.0,
            _ => self.below(9) as f64 * 0.5,
        }
    }

    fn region(&mut self) -> LoopRegion {
        let start = self.below(6) as f64 * 0.5;
        region(start, start + self.pick(&[0.25, 0.5, 1.0, 2.0]))
    }

    fn tempo(&mut self) -> TempoMap {
        let value = bpm(self.pick(&[60.0, 90.0, 120.0, 123.456, 171.3]));
        if self.below(3) > 0 {
            return TempoMap::constant(value);
        }
        TempoMap::new([
            TempoPoint::ramp_time(Beat::ZERO, value),
            TempoPoint::step(beat(1.0 + self.below(4) as f64), bpm(150.0)),
        ])
        .unwrap()
    }

    fn at(&mut self, now: u64) -> At {
        match self.below(6) {
            0 => At::NextBlock,
            1 => At::Frame(Frame::new(now.saturating_sub(100) + self.below(1_500))),
            2 => At::Beat(beat(self.beat())),
            3 => At::NextGrid(length(self.pick(&[0.25, 0.5, 1.0]))),
            4 => At::NextBar,
            _ => At::Frame(Frame::new(now)),
        }
    }

    pub(crate) fn command(&mut self, now: u64) -> Command {
        let at = self.at(now);
        match self.below(8) {
            0 => Command::Play { at },
            1 => Command::Stop {
                at,
                mode: self.pick(&[StopMode::Stop, StopMode::Pause, StopMode::ReturnToStart]),
            },
            2 | 3 => Command::Seek {
                to: beat(self.beat()),
                at,
            },
            4 | 5 => Command::Loop {
                region: (self.below(3) > 0).then(|| self.region()),
                at,
            },
            6 => Command::Tempo {
                map: self.tempo(),
                at,
            },
            _ => Command::Meter {
                map: meter(&[(0.0, self.pick(&[2, 3, 4]), 4)]),
                at,
            },
        }
    }

    pub(crate) fn machine(&mut self) -> Machine {
        let rate = SampleRate::new(1_000.0).unwrap();
        let transport = Transport::new(
            self.tempo(),
            meter(&[(0.0, 4, 4)]),
            rate,
            Samples::new(BLOCK as usize),
        );
        let playing = Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        };
        let transport = transport.with_playback(playing).unwrap();
        let transport = match self.below(2) {
            0 => transport,
            _ => transport.with_loop(Some(self.region())).unwrap(),
        };
        let mut machine = Machine::new(transport);
        machine.set_history_length(Samples::new(2 * FRAMES as usize));
        machine
    }
}

/// What readers may have computed stays as it was, the cut snapshot has nothing from its frame on,
/// and nothing postponed starts before the frame it was postponed to.
#[test]
fn postponing_changes_no_frame_that_was_computed() {
    let mut moved = 0;
    for seed in 0..SONGS / 2 {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let mut now = 0;
        for _ in 0..random.below(8) {
            now += random.below(300);
            if random.below(2) == 0 {
                machine.advance(Frame::new(now));
            }
            // What is refused is left out.
            let _ = machine.command(random.command(now), Frame::new(now));
        }
        let computed = now + random.below(600);
        let to = computed + random.below(900);
        let before = machine.clone();
        // Past everything that was given a frame.
        let end = to + 1_500;
        let states = |transport: &Transport, frames: Range<u64>| -> Vec<_> {
            let on = |frame| {
                let frame = Frame::new(frame);
                let transport = transport.at(frame);
                (transport.position_at(frame), transport.loop_region())
            };
            frames.map(on).collect()
        };
        let kept = states(before.transport(), now..computed);

        let cut = before.transport().until(Frame::new(computed));
        assert_eq!(states(&cut, now..computed), kept, "seed {seed}: cut");
        assert!(
            core::iter::successors(cut.next_change(), |(_, after)| after.next_change())
                .all(|(on, _)| on.get() < computed),
            "seed {seed}: a change from {computed} on"
        );
        let cut_states = states(&cut, now..end);
        machine.postpone(Frame::new(computed), Frame::new(to));
        assert_eq!(
            states(machine.transport(), now..computed),
            kept,
            "seed {seed}: computed"
        );
        // Until `to`, what was postponed does not show.
        let until = (to - now) as usize;
        assert_eq!(
            states(machine.transport(), now..to),
            cut_states[..until],
            "seed {seed}: before the frame it was postponed to"
        );
        moved += u64::from(
            states(machine.transport(), now..end) != states(before.transport(), now..end),
        );
        assert_eq!(machine.pending(), before.pending());
    }
    assert!(moved > 50, "{moved}");
}

/// A command takes back what undoes it just when advancing would apply it on `from`.
#[test]
fn what_is_taken_back_agrees_with_what_advancing_does() {
    let mut at_once = 0;
    let mut taken_in_all = 0;
    for seed in 0..SONGS * 4 {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let mut now = 0;
        for _ in 0..random.below(6) {
            now += random.below(300);
            machine.advance(Frame::new(now));
            // What is refused is left out.
            let _ = machine.command(random.command(now), Frame::new(now));
        }
        now += random.below(300);
        machine.advance(Frame::new(now));
        // Sometimes behind what was advanced to.
        let from = Frame::new(now + random.below(1_000) - random.below(200).min(now));
        let command = random.command(from.get());

        let mut done = machine.clone();
        let id = done.command(command.clone(), from).map(|queued| queued.id);
        let applies = id.is_ok_and(|id| {
            done.advance(from.max(Frame::new(now)));
            done.finished().iter().any(|finished| {
                finished.id == id && matches!(finished.result, CommandResult::Applied { .. })
            })
        });

        // With all that waits free to be taken back.
        let mut taking = machine.clone();
        let taken = taking
            .cancel_undoing_if(&command, from, |_, _| true)
            .commands;
        let advanced = from.max(Frame::new(now));
        let mut left_alone = machine.clone();
        left_alone.advance(advanced);
        for waiting in &taken {
            let due_anyway = left_alone.finished().iter().any(|finished| {
                finished.id == waiting.id
                    && matches!(finished.result, CommandResult::Applied { .. })
            });
            assert!(
                !due_anyway,
                "seed {seed}: {command:?} from {from:?} took {waiting:?}, due anyway"
            );
        }
        if applies {
            let id = taking.command(command.clone(), from).unwrap().id;
            taking.advance(advanced);
            assert!(
                taking.finished().iter().any(|finished| finished.id == id
                    && matches!(finished.result, CommandResult::Applied { .. })),
                "seed {seed}: {command:?} from {from:?} lost after taking {taken:?}"
            );
            taken_in_all += taken.len();
        } else {
            assert!(taken.is_empty(), "seed {seed}: {command:?} took {taken:?}");
        }

        // Something far off that would undo it, to see whether it is taken back.
        let later = At::Frame(Frame::new(1 << 40));
        let undoing = match command {
            Command::Play { .. } => Command::Stop {
                at: later,
                mode: StopMode::Pause,
            },
            Command::Stop { .. } => Command::Play { at: later },
            Command::Seek { to, .. } => Command::Seek { to, at: later },
            Command::Loop { .. } => Command::Loop {
                region: None,
                at: later,
            },
            Command::Tempo { ref map, .. } => Command::Tempo {
                map: map.clone(),
                at: later,
            },
            Command::Meter { ref map, .. } => Command::Meter {
                map: map.clone(),
                at: later,
            },
        };
        let undoing = machine.command(undoing, from).unwrap().id;
        let taken = machine.cancel_undoing_if(&command, from, |id, _| id == undoing);
        assert_eq!(
            !taken.commands.is_empty(),
            applies,
            "seed {seed}: {command:?} from {from:?}"
        );
        at_once += u64::from(applies);
    }
    assert!(at_once > SONGS && at_once < 3 * SONGS, "{at_once}");
    assert!(taken_in_all > 100, "{taken_in_all}");
}

/// The passes, found by asking of every frame followed what the one before it left.
fn walk(
    machine: &Machine,
    followed: &[Range<u64>],
    start: Option<Beat>,
    end: Option<Beat>,
) -> Vec<Pass> {
    let mut passes = Vec::new();
    // The frame the pass began on.
    let mut inside = None;
    let mut has_begun = false;
    let mut reached_on = None;
    let mut before: Option<&Transport> = None;
    let mut locate_id = None;
    let mut expected = 0;
    for frame in followed.iter().flat_map(Clone::clone).map(Frame::new) {
        let now = machine.transport_at(frame).unwrap();
        let next = Frame::new(frame.get() + 1);
        let is_playing = matches!(now.playback(), Playback::Playing { .. });
        let is_jump = now.jumps_between(frame, next).total() > 0;
        if frame.get() != expected {
            // What the frame before the gap left can be seen on the one after it.
            if let Some(began) = inside {
                let gap = Frame::new(expected);
                let left = before.unwrap();
                let is_reached = end.is_some_and(|end| {
                    left.next_frame_at(end, gap) == Some(gap) || wraps_at_end(left, gap, end)
                });
                let why = if is_reached || is_at_once(machine, began, gap, start, end) {
                    PassEnd::Reached
                } else {
                    PassEnd::Missed
                };
                passes.push(Pass::Ended {
                    frame: gap,
                    end: why,
                });
                inside = None;
                if why == PassEnd::Reached {
                    reached_on = Some(gap);
                }
            }
            before = None;
        }
        expected = next.get();
        let is_moved = locate_id.is_some_and(|id| id != now.locate_id());
        let reaches = |of: &Transport, beat| of.next_frame_at(beat, frame) == Some(frame);
        // The transport of the frame before says what playback got to; this one's counts too
        // if the song did not jump here.
        let got_to = |beat| before.is_some_and(|before| reaches(before, beat));
        let is_at = |beat| !is_jump && is_playing && reaches(now, beat);
        if let Some(began) = inside
            && frame > began
        {
            let at_once = is_at_once(machine, began, frame, start, end);
            let completes = |end| {
                got_to(end)
                    || is_at(end)
                    || before.is_some_and(|before| wraps_at_end(before, frame, end))
            };
            let why = if at_once || end.is_some_and(completes) {
                Some(PassEnd::Reached)
            } else if !is_playing {
                Some(PassEnd::Stopped)
            } else if is_jump && is_moved {
                Some(PassEnd::Moved)
            } else if is_jump {
                let wrapped = before.and_then(Transport::loop_region);
                let wrapped = wrapped.or_else(|| now.loop_region());
                Some(if wrapped.map(LoopRegion::end) == end {
                    PassEnd::Reached
                } else {
                    PassEnd::Looped
                })
            } else {
                None
            };
            if let Some(why) = why {
                passes.push(Pass::Ended { frame, end: why });
                inside = None;
                if why == PassEnd::Reached {
                    reached_on = Some(frame);
                }
            }
        }
        if inside.is_none() && is_playing {
            let at = now.position_at(frame).beat;
            let is_before_end = end.is_none_or(|end| at < end);
            let is_new = reached_on != Some(frame) || is_jump;
            let begins = match start {
                None => is_new && is_before_end,
                Some(start) => {
                    let lap = has_begun && is_jump && !is_moved && at >= start && is_before_end;
                    // Playing got to it before the jump, and the jump went elsewhere.
                    let is_over = is_jump && frames_to(now, frame, start) >= 1.0;
                    let is_there = reaches(now, start) && !is_over;
                    // Where the song lands on this frame, if it does.
                    let lands_on = if is_jump && !is_moved {
                        now.loop_region().map(LoopRegion::start)
                    } else {
                        starts_from(now, frame)
                    };
                    let is_just_after = lands_on.is_some_and(|beat| {
                        let ahead = frames_from(now, beat, start);
                        let is_here = frames_to(now, frame, beat).abs() < 1.0;
                        let is_before_end = end.is_none_or(|end| beat < end);
                        is_here && ahead <= 0.0 && ahead > -1.0 && is_before_end
                    });
                    (is_new && !is_jump && got_to(start))
                        || (is_new && (is_there || is_just_after))
                        || lap
                }
            };
            if begins {
                passes.push(Pass::Began { frame });
                inside = Some(frame);
                has_begun = true;
                reached_on = None;
            }
        }
        before = Some(now);
        locate_id = Some(now.locate_id());
    }
    passes
}

/// Whether a pass that began on `began` ends on `frame` for having had its end at once. A jump that
/// lands in the range has the end still to come, though playing got to it on that frame.
fn is_at_once(
    machine: &Machine,
    began: Frame,
    frame: Frame,
    start: Option<Beat>,
    end: Option<Beat>,
) -> bool {
    let next = Frame::new(began.get() + 1);
    let now = machine.transport_at(began).unwrap();
    let at = now.position_at(began).beat;
    frame == next
        && end.is_some_and(|end| {
            let is_in = at < end && start.is_none_or(|start| at >= start);
            let lands_in = is_in && now.jumps_between(began, next).total() > 0;
            !lands_in && (at >= end || now.next_frame_at(end, began) == Some(began))
        })
}

/// The frames, at the 1 kHz of these machines, that the song needs from `frame` to `beat` if it does
/// not jump.
fn frames_to(song: &Transport, frame: Frame, beat: Beat) -> f64 {
    frames_from(song, song.position_at(frame).beat, beat)
}

fn frames_from(song: &Transport, from: Beat, to: Beat) -> f64 {
    let map = song.tempo_map();
    (map.seconds_at(to).get() - map.seconds_at(from).get()) * 1_000.0
}

/// The beat playback starts from, if it does so on `frame`.
fn starts_from(song: &Transport, frame: Frame) -> Option<Beat> {
    match song.playback() {
        Playback::Playing { since, from } if since == frame => Some(from),
        _ => None,
    }
}

/// Whether `left`, going on to `frame`, wraps there in a loop that ends on `end`.
fn wraps_at_end(left: &Transport, frame: Frame, end: Beat) -> bool {
    let next = Frame::new(frame.get() + 1);
    left.loop_region().map(LoopRegion::end) == Some(end)
        && left.jumps_between(frame, next).total() > 0
}

#[test]
fn a_tracker_agrees_with_a_walk_over_every_frame() {
    let mut ends = [0_u64; 5];
    for seed in 0..SONGS {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let mut now = 0;
        for _ in 0..random.below(8) {
            now += random.below(900);
            machine.advance(Frame::new(now));
            let _ = machine.command(random.command(now), Frame::new(now));
        }
        machine.advance(Frame::new(FRAMES));

        // Now and then less than a frame before a beat that loops end on.
        let bound = |random: &mut Random| {
            let before = random.pick(&[0.0, 0.0, 0.000_01, 0.000_5]);
            (random.beat() - before).max(0.0)
        };
        let start = (random.below(5) > 0).then(|| bound(&mut random));
        let width = match random.below(3) {
            // Shorter than a frame, or about one.
            0 => random.pick(&[0.000_01, 0.001, 0.002, 0.003]),
            _ => random.pick(&[0.25, 0.5, 1.0, 2.0, 4.0]),
        };
        let end =
            (random.below(5) > 0).then(|| start.unwrap_or_else(|| bound(&mut random)) + width);
        let (start, end) = (start.map(beat), end.map(beat));
        let bounds = (
            start.map_or(core::ops::Bound::Unbounded, core::ops::Bound::Included),
            end.map_or(core::ops::Bound::Unbounded, core::ops::Bound::Excluded),
        );
        let mut tracker = BeatRangeTracker::new(bounds).unwrap();

        let mut passes = Vec::new();
        let mut followed = Vec::new();
        let mut from = 0;
        while from < FRAMES {
            // Now and then frames are left out.
            if random.below(20) == 0 {
                from += random.below(700);
                if from >= FRAMES {
                    break;
                }
            }
            let to = FRAMES.min(from + 1 + random.below(BLOCK));
            followed.push(from..to);
            for (span, transport) in machine.spans(Frame::new(from)..Frame::new(to)) {
                passes.extend(tracker.follow(transport, span));
            }
            from = to;
        }
        // What ends on the frame after the last can be given with them, and the walk stops before.
        let last = followed.last().map_or(0, |span| span.end);
        passes.retain(|pass| match *pass {
            Pass::Began { frame } | Pass::Ended { frame, .. } => frame.get() < last,
        });
        for pass in &passes {
            match *pass {
                Pass::Ended { end, .. } => ends[end as usize] += 1,
                // Whatever the walk says, the song is in the range by the end of the first frame.
                Pass::Began { frame } => {
                    let song = machine.transport_at(frame).unwrap();
                    let ahead = start.map(|start| frames_to(song, frame, start));
                    assert!(
                        ahead.is_none_or(|ahead| ahead < 1.0),
                        "seed {seed}: a pass begins {ahead:?} frames before its start"
                    );
                }
            }
        }
        assert_eq!(
            passes,
            walk(&machine, &followed, start, end),
            "seed {seed}: from {start:?} to {end:?}"
        );
    }
    assert!(ends.iter().all(|count| *count > 20), "{ends:?}");
}

/// The frame told of a waiting command is the one `finished` reports when it comes, and a command
/// that is told none does not take effect.
#[test]
fn the_frame_told_of_a_command_is_the_one_it_takes_effect_on() {
    let (mut applied, mut moved, mut without) = (0, 0, 0);
    for seed in 0..SONGS * 4 {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let mut now = 0;
        let mut ids = Vec::new();
        for _ in 0..1 + random.below(8) {
            now += random.below(300);
            machine.advance(Frame::new(now));
            let queued = machine.command(random.command(now), Frame::new(now));
            ids.extend(queued.map(|queued| queued.id));
        }
        // Some are postponed, which moves them.
        if random.below(3) == 0 {
            let before: Vec<_> = ids.iter().map(|id| machine.command_frame(*id)).collect();
            machine.postpone(Frame::new(now), Frame::new(now + random.below(900)));
            moved += ids
                .iter()
                .zip(before)
                .filter(|(id, frame)| machine.command_frame(**id) != *frame)
                .count();
        }
        let told: Vec<_> = ids
            .iter()
            .filter(|id| machine.is_waiting(**id))
            .map(|id| (*id, machine.command_frame(*id)))
            .collect();
        for id in &ids {
            assert!(
                machine.is_waiting(*id) || machine.command_frame(*id).is_none(),
                "seed {seed}: {id:?} is done"
            );
        }

        // Past every frame a command can have been given.
        let mut reported = Vec::new();
        while let Some(frame) = machine
            .deadline()
            .filter(|frame| frame.get() < now + 100_000)
        {
            machine.advance(frame);
            reported.extend_from_slice(machine.finished());
        }
        for (id, told) in told {
            let frame = reported.iter().find_map(|finished| match finished.result {
                CommandResult::Applied { frame } if finished.id == id => Some(frame),
                _ => None,
            });
            assert_eq!(told, frame, "seed {seed}: {id:?}");
            applied += u64::from(frame.is_some());
            without += u64::from(frame.is_none());
        }
    }
    assert!(applied > 1_000, "{applied}");
    assert!(moved > 50, "{moved}");
    assert!(without > 50, "{without}");
}

/// Whatever is given or cancelled after an advance, what played before it stays.
#[test]
fn what_was_advanced_to_does_not_change() {
    for seed in 0..SONGS {
        let mut random = Random::new(seed);
        let mut machine = random.machine();
        let mut now = 0;
        let mut ids = Vec::new();
        for _ in 0..random.below(8) {
            now += random.below(300);
            machine.advance(Frame::new(now));
            let queued = machine.command(random.command(now), Frame::new(now));
            ids.extend(queued.map(|queued| queued.id));
        }
        now += random.below(300);
        machine.advance(Frame::new(now));
        let played: Vec<_> = (0..now.min(FRAMES))
            .step_by(7)
            .map(|frame| machine.position_at(Frame::new(frame)).unwrap())
            .collect();

        for _ in 0..4 {
            let from = Frame::new(random.below(now + 1));
            if random.below(2) == 0 && !ids.is_empty() {
                let id = random.pick(&ids);
                let _ = machine.cancel_if(from, |waiting, _| waiting == id);
            } else {
                let _ = machine.command(random.command(from.get()), from);
            }
            machine.advance(Frame::new(now + random.below(500)));
        }
        for position in played {
            assert_eq!(
                machine.position_at(position.frame),
                Some(position),
                "seed {seed}"
            );
        }
    }
}
