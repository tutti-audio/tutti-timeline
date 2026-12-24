//! Locate, then roll: gather readiness before playback starts.

use crate::transport::Locates;
use alloc::vec;
use alloc::vec::Vec;
use tutti_units::{Beat, Frame, Samples};

/// Why a [`Locate`] says to roll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Roll {
    /// Every clip is prepared for the locate.
    Ready,
    /// The bound has passed with a clip still not prepared.
    BoundPassed,
}

/// A [`Locate`] was told of a clip it does not count: it has fewer than the index given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the locate has no clip {0}")]
pub struct NoSuchClip(pub usize);

/// A locate that waits for its clips before playback rolls, as a DAW gets there first: the
/// transport is moved while stopped, each clip prepares for the new position, and playback
/// starts once all of them report it or a bound passes.
///
/// It is a plain value: it holds which [`Locates`] count is pending and on what beat, which
/// clips have reported being prepared for that count, and the frame its bound ends on. It
/// starts no thread and touches no transport: the caller gives it each clip's
/// [report](Self::report), asks [`poll`](Self::poll) with the frame it is on, and issues the
/// play. A "clip" here is anything that has to prepare.
///
/// The bound is for a source that never delivers, not for pacing: a clip that is not ready
/// when it passes is silent until it is. An offline render gives none.
///
/// A further locate is a new value.
///
/// # Examples
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{At, Command, Locate, Machine, Roll, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
/// let mut machine = Machine::new(transport);
///
/// let (to, now) = (Beat::new(16.0), Frame::new(0));
/// machine.command(Command::Seek { to, at: At::NextBlock }, now)?;
/// let count = machine.advance(now).unwrap().locates();
///
/// let mut locate = Locate::new(count, to, 2, now, Some(Samples::new(96_000)));
/// locate.report(0, Some(count))?;
/// assert_eq!(locate.poll(now), None);
/// locate.report(1, Some(count))?;
/// assert_eq!(locate.poll(now), Some(Roll::Ready));
/// machine.command(Command::Play { at: At::NextBlock }, now)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Locate {
    count: Locates,
    target: Beat,
    deadline: Option<Frame>,
    ready: Vec<bool>,
    waiting: usize,
}

impl Locate {
    /// Creates the locate counted as `count`, on beat `target`, that waits for `clips` clips
    /// from frame `now` for `bound` frames at the most, or with no bound. No clip is prepared
    /// yet.
    ///
    /// This allocates; nothing else on it does.
    #[must_use]
    pub fn new(
        count: Locates,
        target: Beat,
        clips: usize,
        now: Frame,
        bound: Option<Samples>,
    ) -> Self {
        Self {
            count,
            target,
            deadline: bound.map(|bound| now + bound),
            ready: vec![false; clips],
            waiting: clips,
        }
    }

    /// Returns the locate count the clips are to be prepared for.
    #[must_use]
    pub fn count(&self) -> Locates {
        self.count
    }

    /// Returns the beat the locate is on.
    #[must_use]
    pub fn target(&self) -> Beat {
        self.target
    }

    /// Returns the frame the bound passes on, or `None` without one.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.deadline
    }

    /// Returns how many clips are not prepared.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting
    }

    /// Takes the reading of clip `clip`: the locate count it is prepared for, or `None` if it
    /// is prepared for none. The last reading of a clip is the one that counts, so a clip that
    /// has to prepare again is waited for again.
    ///
    /// # Errors
    ///
    /// [`NoSuchClip`] if `clip` is not less than the number of clips given to
    /// [`new`](Self::new).
    pub fn report(&mut self, clip: usize, prepared: Option<Locates>) -> Result<(), NoSuchClip> {
        let ready = self.ready.get_mut(clip).ok_or(NoSuchClip(clip))?;
        let now = prepared == Some(self.count);
        match (*ready, now) {
            (false, true) => self.waiting -= 1,
            (true, false) => self.waiting += 1,
            _ => {}
        }
        *ready = now;
        Ok(())
    }

    /// Returns why to roll on frame `now`, or `None` to wait: every clip is prepared, or the
    /// bound has passed.
    #[must_use]
    pub fn poll(&self, now: Frame) -> Option<Roll> {
        if self.waiting == 0 {
            Some(Roll::Ready)
        } else if self.deadline.is_some_and(|deadline| now >= deadline) {
            Some(Roll::BoundPassed)
        } else {
            None
        }
    }
}
