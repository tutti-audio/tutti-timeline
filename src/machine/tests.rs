//! The plan a machine keeps is the plan worked out from nothing.

use super::Machine;
use crate::at::At;
use crate::command::{Command, CommandId, StopMode};
use crate::loop_region::LoopRegion;
use crate::transport::{Playback, Transport};
use alloc::sync::Arc;
use alloc::vec::Vec;
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const SONGS: u64 = 1_500;

/// The same numbers on every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    /// At 1 kHz and 120 BPM a beat is 500 frames.
    fn command(&mut self, now: u64) -> Command {
        let at = match self.below(5) {
            0 => At::NextBlock,
            1 => At::Frame(Frame::new(now + self.below(1_500))),
            2 => At::Beat(Beat::new(self.below(9) as f64 * 0.5)),
            3 => At::NextBar,
            _ => At::Frame(Frame::new(now.saturating_sub(self.below(100)))),
        };
        match self.below(8) {
            0 | 1 => Command::Play { at },
            2 => Command::Stop {
                at,
                mode: [StopMode::Stop, StopMode::Pause, StopMode::ReturnToStart]
                    [self.below(3) as usize],
            },
            3 | 4 => Command::Seek {
                to: Beat::new(self.below(9) as f64 * 0.5),
                at,
            },
            5 => Command::Loop {
                region: LoopRegion::new(Beat::new(1.0), Beat::new(1.0 + self.below(3) as f64)),
                at,
            },
            _ => Command::Tempo {
                map: TempoMap::constant(Bpm::new(60.0 + 30.0 * self.below(4) as f64).unwrap()),
                at,
            },
        }
    }
}

/// A machine that is at the last past state of `machine` and is given what waits there.
fn from_nothing(machine: &Machine) -> Machine {
    let mut fresh = Machine::new(machine.now.transport.clone());
    fresh.now = Arc::clone(&machine.now);
    fresh.stepped = machine.stepped;
    fresh.open = machine.open;
    fresh.floor = machine.floor;
    fresh.next_id = machine.next_id;
    fresh.waiting = machine.waiting.clone();
    // The ids already given: a plan from nothing knows no others.
    fresh.moves = machine.moves.clone();
    fresh.replan();
    fresh
}

/// What the public reads say of `machine` and of the commands `ids`.
fn reads(machine: &Machine, ids: &[CommandId]) -> impl PartialEq + core::fmt::Debug + use<> {
    let steps: Vec<_> = ids
        .iter()
        .filter(|id| machine.is_waiting(**id))
        .map(|id| {
            let step = machine.command_step(*id);
            let step = step.map(|step| (step.frame, step.result, step.transport.clone()));
            (*id, machine.command_frame(*id), step)
        })
        .collect();
    (
        machine.transport().clone(),
        machine.deadline(),
        machine.pending(),
        steps,
    )
}

#[test]
fn after_every_call_the_reads_are_those_of_a_plan_made_from_nothing() {
    let (mut planned, mut moved) = (0, 0);
    for seed in 0..SONGS {
        let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
        let rate = SampleRate::new(1_000.0).unwrap();
        let transport = Transport::new(tempo, MeterMap::default(), rate, Samples::new(64));
        let playing = Playback::Playing {
            since: Frame::ZERO,
            from: Beat::ZERO,
        };
        let mut machine = Machine::new(match random.below(2) {
            0 => transport,
            _ => transport.with_playback(playing).unwrap(),
        });
        let mut ids: Vec<CommandId> = Vec::new();
        let mut now = 0;
        for call in 0..24 {
            match random.below(9) {
                0 => {
                    now += random.below(600);
                    machine.advance(Frame::new(now));
                }
                1 if !ids.is_empty() => {
                    let taken = ids[random.below(ids.len() as u64) as usize];
                    let _ = machine.cancel_if(Frame::new(now), |id, _| id == taken);
                }
                2 => {
                    let command = random.command(now);
                    let _ = machine.cancel_undoing_if(&command, Frame::new(now), |_, _| true);
                }
                3 => {
                    let computed = now + random.below(600);
                    let to = computed + random.below(600);
                    let before = machine.transport().clone();
                    let after = machine.postpone(Frame::new(computed), Frame::new(to));
                    moved += u32::from(*after != before);
                }
                4 => machine.set_history_length(Samples::new(random.below(2) as usize * 2_000)),
                _ => {
                    let from = Frame::new(now + random.below(300));
                    if let Ok(queued) = machine.command(random.command(now), from) {
                        ids.push(queued.id);
                    }
                }
            }
            assert_eq!(
                reads(&machine, &ids),
                reads(&from_nothing(&machine), &ids),
                "seed {seed}, call {call}"
            );
            planned += u32::from(machine.deadline().is_some());
        }
    }
    assert!(planned > 10_000 && moved > 500, "{planned} {moved}");
}

/// The beat that a waiting stop goes back to is another with each play before it, and so is the id
/// of the move. However long the stop waits, no more of them are kept than commands can wait.
#[test]
fn a_command_that_waits_keeps_a_bounded_number_of_moves() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let rate = SampleRate::new(1_000.0).unwrap();
    let transport = Transport::new(tempo, MeterMap::default(), rate, Samples::new(64));
    let mut machine = Machine::new(transport);
    let mut give = |command, now| {
        machine.command(command, Frame::new(now)).unwrap();
        machine.advance(Frame::new(now));
        machine.moves.given.len()
    };
    let at = At::Frame(Frame::new(1_000_000));
    let mode = StopMode::ReturnToStart;
    give(Command::Stop { at, mode }, 0);
    let (at, mode) = (At::NextBlock, StopMode::Pause);
    for round in 1..=100 {
        let to = Beat::new(round as f64);
        give(Command::Seek { to, at }, round * 30);
        let kept = give(Command::Play { at }, round * 30 + 10);
        // Beat 0, where the song starts, and one for each play.
        assert_eq!(kept, Machine::CAPACITY.min(1 + round as usize));
        give(Command::Stop { at, mode }, round * 30 + 20);
    }
}
