//! Random songs, against what advancing does and against a plain walk over every frame.
//!
//! The sample rate is 1 kHz, so at 120 BPM a beat is 500 frames and a walk is short.

use crate::common::{beat, bpm, length, meter, region};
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
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    fn below(&mut self, limit: u64) -> u64 {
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

    fn command(&mut self, now: u64) -> Command {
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

    fn machine(&mut self) -> Machine {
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

/// A command takes back what undoes it just when advancing would apply it on `from`.
#[test]
fn what_is_taken_back_agrees_with_what_advancing_does() {
    let mut at_once = 0;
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
}

/// The passes, found by asking of every frame what the one before it left.
fn walk(machine: &Machine, start: Option<Beat>, end: Option<Beat>) -> Vec<Pass> {
    let mut passes = Vec::new();
    // The frame the pass began on.
    let mut inside = None;
    let mut has_begun = false;
    let mut reached_on = None;
    let mut before: Option<&Transport> = None;
    for frame in (0..FRAMES).map(Frame::new) {
        let now = machine.transport_at(frame).unwrap();
        let next = Frame::new(frame.get() + 1);
        let is_playing = matches!(now.playback(), Playback::Playing { .. });
        let is_jump = now.jumps_between(frame, next).total() > 0;
        let is_moved = before.is_some_and(|before| before.locates() != now.locates());
        let reaches = |of: &Transport, beat| of.next_frame_at(beat, frame) == Some(frame);
        // The transport of the frame before says what playback got to; this one's counts too
        // if the song did not jump here.
        let got_to = |beat| before.is_some_and(|before| reaches(before, beat));
        let is_at = |beat| !is_jump && is_playing && reaches(now, beat);
        if let Some(began) = inside
            && frame > began
        {
            let beat_at_start = machine.position_at(began).unwrap().beat;
            let at_once = frame.get() == began.get() + 1
                && end.is_some_and(|end| {
                    beat_at_start >= end
                        || machine
                            .transport_at(began)
                            .unwrap()
                            .next_frame_at(end, began)
                            == Some(began)
                });
            let why = if at_once || end.is_some_and(|end| got_to(end) || is_at(end)) {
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
                    (is_new && !is_jump && got_to(start)) || (is_new && reaches(now, start)) || lap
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
    }
    passes
}

#[test]
fn a_tracker_agrees_with_a_walk_over_every_frame() {
    let mut ends = [0_u64; 4];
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

        let start = (random.below(5) > 0).then(|| random.beat());
        let width = match random.below(3) {
            // Shorter than a frame, or about one.
            0 => random.pick(&[0.000_01, 0.001, 0.002, 0.003]),
            _ => random.pick(&[0.25, 0.5, 1.0, 2.0, 4.0]),
        };
        let end = (random.below(5) > 0).then(|| start.unwrap_or_else(|| random.beat()) + width);
        let (start, end) = (start.map(beat), end.map(beat));
        let bounds = (
            start.map_or(core::ops::Bound::Unbounded, core::ops::Bound::Included),
            end.map_or(core::ops::Bound::Unbounded, core::ops::Bound::Excluded),
        );
        let mut tracker = BeatRangeTracker::new(bounds).unwrap();

        let mut passes = Vec::new();
        let mut from = 0;
        while from < FRAMES {
            let to = FRAMES.min(from + 1 + random.below(BLOCK));
            for (span, transport) in machine.spans(Frame::new(from)..Frame::new(to)) {
                passes.extend(tracker.follow(transport, span));
            }
            from = to;
        }
        // What ends on the frame after the last can be given with them.
        passes.retain(|pass| match *pass {
            Pass::Began { frame } | Pass::Ended { frame, .. } => frame.get() < FRAMES,
        });
        for pass in &passes {
            if let Pass::Ended { end, .. } = pass {
                ends[*end as usize] += 1;
            }
        }
        assert_eq!(
            passes,
            walk(&machine, start, end),
            "seed {seed}: from {start:?} to {end:?}"
        );
    }
    assert!(ends.iter().all(|count| *count > 20), "{ends:?}");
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
