//! The song, and the one plan of what the waiting commands do to it.

use super::CAPACITY;
use crate::at::At;
use crate::command::{Command, CommandId, CommandResult, StopMode};
use crate::transport::{Change, LocateId, Playback, Transport};
use alloc::sync::Arc;
use alloc::vec::Vec;
use tutti_units::{Beat, Frame};

/// The song as it is between two commands: playing or stopped, its maps and its loop, and the
/// beat play last began on.
#[derive(Clone, Debug)]
pub(super) struct Song {
    /// With nothing queued.
    pub(super) transport: Transport,
    pub(super) play_start: Beat,
}

/// A command that has not taken effect.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    pub(super) id: CommandId,
    pub(super) command: Arc<Command>,
    /// The first frame it can take effect on, from which its time is resolved.
    pub(super) earliest: Frame,
}

/// What a command does, or did, on its frame.
#[derive(Clone, Debug)]
pub(super) struct Step {
    pub(super) frame: Frame,
    pub(super) command: CommandId,
    pub(super) queued_command: Arc<Command>,
    pub(super) result: CommandResult,
    /// The song after it: that of the step before, the same `Arc`, if it changes nothing.
    pub(super) song: Arc<Song>,
    /// The time it names passed before it could take effect.
    pub(super) is_late: bool,
}

/// When a waiting command is due.
#[derive(Clone, Copy)]
struct Due {
    frame: Frame,
    /// The time it names passed before it could be resolved to a frame.
    passed: bool,
}

/// The ids of the moves of waiting commands: one for each command and beat it goes to.
///
/// A command given can send one that waits to another beat, and taking it back sends that one to
/// the old beat again, under the old id. So the beats of a command are kept, the newest used last,
/// but no more than commands can wait: that many is as far as taking back can go.
#[derive(Clone, Debug)]
pub(super) struct Moves {
    pub(super) given: Vec<(CommandId, Beat, LocateId)>,
    /// The id given last.
    last: LocateId,
}

impl Moves {
    /// Numbers on from `last`.
    pub(super) fn new(last: LocateId) -> Self {
        Self {
            given: Vec::new(),
            last,
        }
    }

    /// Returns the id of the move that `command` makes to `beat`.
    fn id(&mut self, command: CommandId, beat: Beat) -> LocateId {
        let known = self
            .given
            .iter()
            .position(|m| m.0 == command && m.1 == beat);
        let entry = if let Some(index) = known {
            self.given.remove(index)
        } else {
            if self.given.iter().filter(|m| m.0 == command).count() == CAPACITY
                && let Some(oldest) = self.given.iter().position(|m| m.0 == command)
            {
                self.given.remove(oldest);
            }
            self.last = self.last.next();
            (command, beat, self.last)
        };
        self.given.push(entry);
        entry.2
    }

    /// Forgets the moves of the commands that no longer wait. Their ids are not given again.
    pub(super) fn keep(&mut self, waiting: &[Waiting]) {
        self.given
            .retain(|m| waiting.iter().any(|waiting| waiting.id == m.0));
    }
}

/// Works out what the waiting commands do to `song`, none of them before frame `after`: a step
/// for each that has a frame, in the order they take effect.
///
/// `waiting` is in the order given. Commands due on one frame apply in that order, and a stop
/// cancels the plays given before it that still wait.
pub(super) fn plan(
    song: &Arc<Song>,
    mut after: Frame,
    waiting: &[Waiting],
    moves: &mut Moves,
) -> Vec<Step> {
    let mut song = Arc::clone(song);
    let mut left: Vec<&Waiting> = waiting.iter().collect();
    let mut steps = Vec::with_capacity(waiting.len());
    // Each turn ends at least one command.
    loop {
        // All that is due on the next frame is found before any applies: one does not move
        // another that was due with it.
        let due: Vec<(CommandId, Frame, Due)> = left
            .iter()
            .filter_map(|waiting| {
                let from = waiting.earliest.max(after);
                let due = song.due(&waiting.command, from)?;
                Some((waiting.id, due.frame.max(from), due))
            })
            .collect();
        let Some(frame) = due.iter().map(|&(_, on, _)| on).min() else {
            return steps;
        };
        for (id, _, due) in due.into_iter().filter(|&(_, on, _)| on == frame) {
            let Some(index) = left.iter().position(|waiting| waiting.id == id) else {
                continue;
            };
            let taken = left.remove(index);
            let command = &*taken.command;
            if let Some(mut next) = song.after(command, frame) {
                if next.transport.locate_id() != song.transport.locate_id() {
                    let beat = next.transport.stopped_beat();
                    next.transport.set_locate_id(moves.id(id, beat));
                }
                song = Arc::new(next);
            }
            steps.push(Step {
                frame,
                command: id,
                queued_command: Arc::clone(&taken.command),
                result: CommandResult::Applied { frame },
                song: Arc::clone(&song),
                is_late: due.passed || due.frame < frame,
            });
            if matches!(command, Command::Stop { .. }) {
                left.retain(|waiting| {
                    let is_cancelled =
                        waiting.id < id && matches!(*waiting.command, Command::Play { .. });
                    if is_cancelled {
                        steps.push(Step {
                            frame,
                            command: waiting.id,
                            queued_command: Arc::clone(&waiting.command),
                            result: CommandResult::Cancelled,
                            song: Arc::clone(&song),
                            is_late: false,
                        });
                    }
                    !is_cancelled
                });
            }
        }
        after = frame;
    }
}

/// Returns the snapshot of `song` with the changes that `steps` make queued in it.
pub(super) fn snapshot(song: &Arc<Song>, steps: &[Step]) -> Transport {
    let mut changes: Vec<Change> = Vec::new();
    let mut before = song;
    for step in steps {
        if Arc::ptr_eq(before, &step.song) {
            continue;
        }
        before = &step.song;
        let transport = step.song.transport.clone();
        match changes.last_mut() {
            Some(last) if last.frame == step.frame => last.transport = transport,
            _ => changes.push(Change {
                frame: step.frame,
                transport,
            }),
        }
    }
    let next = changes.into_iter().rev().fold(None, |after, mut change| {
        change.transport.set_next(after);
        Some(Arc::new(change))
    });
    let mut transport = song.transport.clone();
    transport.set_next(next);
    transport
}

impl Song {
    /// Returns the song after `command` takes effect on frame `now`, or `None` if it changes
    /// nothing.
    ///
    /// This is the table of what each command does.
    fn after(&self, command: &Command, now: Frame) -> Option<Self> {
        let beat = self.transport.position_at(now).beat;
        let is_playing = matches!(self.transport.playback(), Playback::Playing { .. });
        let stopped = |beat| Playback::Stopped { beat };
        let from_here = |from| Playback::Playing { since: now, from };
        // The position stays where it is from `now` on; playing on keeps it under a new anchor.
        let carried = if is_playing {
            from_here(beat)
        } else {
            stopped(beat)
        };
        let mut song = self.clone();
        let transport = &mut song.transport;
        match command {
            Command::Play { .. } => {
                if is_playing {
                    return None;
                }
                song.play_start = beat;
                transport.change(now, from_here(beat), false);
            }
            Command::Stop { mode, .. } => {
                let to = match mode {
                    StopMode::Stop => Beat::ZERO,
                    StopMode::Pause => beat,
                    StopMode::ReturnToStart => self.play_start,
                };
                if !is_playing && to == beat {
                    return None;
                }
                transport.change(now, stopped(to), to != beat);
            }
            &Command::Seek { to, .. } => {
                let playback = if is_playing {
                    from_here(to)
                } else {
                    stopped(to)
                };
                transport.change(now, playback, true);
                // On the frame play begins on, nothing has played from the old beat.
                if is_playing && transport.roll_frame() == Some(now) {
                    song.play_start = to;
                }
            }
            &Command::Loop { region, .. } => {
                if region == transport.loop_region() {
                    return None;
                }
                transport.change(now, carried, false);
                transport.set_loop(region);
            }
            Command::Tempo { map, .. } => {
                if map == transport.tempo_map() {
                    return None;
                }
                transport.change(now, carried, false);
                transport.set_tempo(map.clone());
            }
            Command::Meter { map, .. } => {
                if map == transport.meter_map() {
                    return None;
                }
                // The meter is no part of where the position is: the anchor stays, so every
                // frame reads the same beat, to the bit.
                transport.set_meter(map.clone());
            }
        }
        transport.count_change(now);
        Some(song)
    }

    /// Returns when `command` is due in this song, its time resolved from frame `from`, or `None`
    /// if nothing brings it to a frame.
    fn due(&self, command: &Command, from: Frame) -> Option<Due> {
        let on = |frame| Due {
            frame,
            passed: false,
        };
        let transport = &self.transport;
        match command.at() {
            At::Frame(frame) => Some(on(frame)),
            At::NextBlock => Some(on(from)),
            At::NextGrid(grid) => transport.next_grid_frame(grid, from).map(on),
            At::NextBar => transport.next_bar_frame(from).map(on),
            At::Beat(beat) => {
                if matches!(transport.playback(), Playback::Stopped { .. }) {
                    return None;
                }
                match transport.next_frame_at(beat, from) {
                    Some(frame) => Some(on(frame)),
                    None => (beat < transport.position_at(from).beat).then_some(Due {
                        frame: from,
                        passed: true,
                    }),
                }
            }
        }
    }
}
