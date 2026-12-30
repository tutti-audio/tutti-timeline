//! The steps that are over, for as long as they are kept.

use super::plan::{Song, Step};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use tutti_units::{Frame, Samples};

/// The steps that `advance` moved: those within the history, and those of its last call.
///
/// `open` is the frame of the last `advance` in all that follows.
#[derive(Clone, Debug)]
pub(super) struct Past {
    length: Samples,
    /// The song before the oldest step kept.
    before: Arc<Song>,
    /// Oldest first.
    steps: VecDeque<Step>,
    /// No frame before this one is answered for.
    known_from: Frame,
    /// The frame of the last step that changed the song.
    changed_on: Frame,
}

impl Past {
    pub(super) fn new(known_from: Frame, song: Arc<Song>) -> Self {
        Self {
            length: Samples::ZERO,
            before: song,
            steps: VecDeque::new(),
            known_from,
            changed_on: Frame::ZERO,
        }
    }

    pub(super) fn length(&self) -> Samples {
        self.length
    }

    /// Returns the first frame whose song is still known.
    pub(super) fn oldest_frame(&self, open: Frame) -> Frame {
        if self.length == Samples::ZERO {
            return self.known_from;
        }
        let kept = open.get().saturating_sub(self.length.get() as u64);
        self.known_from.max(Frame::new(kept))
    }

    /// Keeps `step`, which `changes` the song or not.
    pub(super) fn push(&mut self, step: Step, changes: bool) {
        if changes {
            self.changed_on = step.frame;
            // Without a history, only what is in force now is known.
            if self.length == Samples::ZERO {
                self.known_from = step.frame;
            }
        }
        self.steps.push_back(step);
    }

    /// Drops the steps older than the history, but for the newest `last_call`.
    pub(super) fn forget_old(&mut self, open: Frame, last_call: usize) {
        let kept_from = open.get().saturating_sub(self.length.get() as u64);
        while self.steps.len() > last_call
            && self
                .steps
                .front()
                .is_some_and(|step| self.length == Samples::ZERO || step.frame.get() < kept_from)
        {
            if let Some(step) = self.steps.pop_front() {
                self.before = step.song;
            }
        }
    }

    pub(super) fn set_length(&mut self, length: Samples, open: Frame, last_call: usize) {
        // What is forgotten already stays so.
        self.known_from = self.oldest_frame(open);
        self.length = length;
        if length == Samples::ZERO {
            self.known_from = self.known_from.max(self.changed_on);
        }
        self.forget_old(open, last_call);
    }

    /// The steps kept, oldest first.
    pub(super) fn steps(&self) -> impl DoubleEndedIterator<Item = &Step> {
        self.steps.iter()
    }

    pub(super) fn step(&self, command: crate::command::CommandId) -> Option<&Step> {
        self.steps.iter().rev().find(|step| step.command == command)
    }

    /// Returns the song in force on `frame`, one the past [knows](Self::oldest_frame).
    pub(super) fn song_on(&self, frame: Frame) -> &Arc<Song> {
        self.song_before(self.steps_up_to(frame))
    }

    /// Returns `frames` cut where a step changed the song, up to the last one that did, each
    /// piece with the song in force on it. `frames` starts on a frame the past knows.
    ///
    /// What is left of `frames` is from [`changed_on`](Self::changed_on) on.
    pub(super) fn pieces(
        &self,
        frames: core::ops::Range<Frame>,
    ) -> impl Iterator<Item = (core::ops::Range<Frame>, &Arc<Song>)> {
        let index = self.steps_up_to(frames.start);
        let mut song = self.song_before(index);
        let mut start = frames.start;
        let mut steps = self.steps.range(index..);
        core::iter::from_fn(move || {
            for step in steps.by_ref() {
                if start >= frames.end {
                    break;
                }
                if Arc::ptr_eq(&step.song, song) {
                    continue;
                }
                let before = core::mem::replace(&mut song, &step.song);
                // Further changes on one frame make no piece of their own.
                if start < step.frame {
                    let from = start;
                    start = step.frame.min(frames.end);
                    return Some((from..start, before));
                }
            }
            None
        })
    }

    pub(super) fn changed_on(&self) -> Frame {
        self.changed_on
    }

    fn steps_up_to(&self, frame: Frame) -> usize {
        self.steps.partition_point(|step| step.frame <= frame)
    }

    fn song_before(&self, index: usize) -> &Arc<Song> {
        match index.checked_sub(1) {
            Some(last) => &self.steps[last].song,
            None => &self.before,
        }
    }
}
