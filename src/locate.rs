//! Waiting for players to be ready before playback starts.

use crate::transport::LocateId;
use alloc::vec;
use alloc::vec::Vec;
use tutti_units::{Beat, Frame, Samples};

/// Why [`Locate::poll`] says to start playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Roll {
    /// Every clip is ready.
    Ready,
    /// The time limit passed while a clip was still not ready.
    BoundPassed,
}

/// A clip number that a [`Locate`] does not count, given to [`Locate::report`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the locate has no clip {0}")]
pub struct NoSuchClip(pub usize);

/// Waits until every player is ready at a new position, or until a time limit passes.
///
/// A player that reads a file from disk needs a moment after a seek before it can play. A DAW
/// therefore moves to the new position while stopped, waits for its players, and only then starts.
/// A `Locate` keeps the score of that wait. Here a "clip" is anything that has to get ready.
///
/// It does not start playing itself, and has no clock or thread. You [report](Self::report) each
/// clip, call [`poll`](Self::poll) with the current frame, and give the play command when it says
/// so.
///
/// # Examples
///
/// Seek while stopped, wait for two clips, then play:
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
/// let id = machine.transport().at(now).locate_id();
///
/// let mut locate = Locate::new(id, to, 2, now, Some(Samples::new(96_000)));
/// locate.report(0, Some(id))?;
/// assert_eq!(locate.poll(now), None);
/// locate.report(1, Some(id))?;
/// assert_eq!(locate.poll(now), Some(Roll::Ready));
/// machine.command(Command::Play { at: At::NextBlock }, now)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # The time limit
///
/// The limit is for a source that never delivers, not for keeping time. A clip that is not ready
/// when it passes stays silent until it is. An offline render, which can wait as long as it takes,
/// gives no limit.
///
/// # A second seek
///
/// Make a new `Locate` for each seek.
#[derive(Clone, Debug, PartialEq)]
pub struct Locate {
    id: LocateId,
    target: Beat,
    deadline: Option<Frame>,
    ready: Vec<bool>,
    waiting: usize,
}

impl Locate {
    /// Creates a wait for `clips` clips at beat `target`, starting on frame `now`.
    ///
    /// `id` is [`Transport::locate_id`](crate::Transport::locate_id) after the seek. `bound` is the
    /// time limit in frames, or `None` for no limit. No clip is ready yet.
    ///
    /// This allocates, and no other method does.
    #[must_use]
    pub fn new(
        id: LocateId,
        target: Beat,
        clips: usize,
        now: Frame,
        bound: Option<Samples>,
    ) -> Self {
        Self {
            id,
            target,
            deadline: bound.map(|bound| now + bound),
            ready: vec![false; clips],
            waiting: clips,
        }
    }

    /// Returns the [`LocateId`] of the move the clips are to get ready for.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroU64;
    /// use tutti_timeline::{Locate, LocateId};
    /// use tutti_units::{Beat, Frame};
    ///
    /// let id = LocateId::new(NonZeroU64::MIN);
    /// let locate = Locate::new(id, Beat::ZERO, 1, Frame::ZERO, None);
    /// assert_eq!(locate.id(), id);
    /// ```
    #[must_use]
    pub fn id(&self) -> LocateId {
        self.id
    }

    /// Returns the beat being moved to.
    #[must_use]
    pub fn target(&self) -> Beat {
        self.target
    }

    /// Returns the frame on which the time limit passes, or `None` without one.
    #[must_use]
    pub fn deadline(&self) -> Option<Frame> {
        self.deadline
    }

    /// Returns how many clips are not ready.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting
    }

    /// Records which seek clip number `clip` is ready for.
    ///
    /// `prepared` is the id the clip is ready for, or `None` if it is ready for none. Only the
    /// last report of a clip counts, so a clip that has to prepare again is waited for again. Clips
    /// are numbered from 0.
    ///
    /// # Errors
    ///
    /// Returns [`NoSuchClip`] if `clip` is not less than the number given to [`new`](Self::new).
    ///
    /// # Examples
    ///
    /// An id from an earlier seek does not make a clip ready:
    ///
    /// ```
    /// use core::num::NonZeroU64;
    /// use tutti_timeline::{Locate, LocateId, NoSuchClip};
    /// use tutti_units::{Beat, Frame};
    ///
    /// let id = |id| LocateId::new(NonZeroU64::new(id).unwrap());
    /// let mut locate = Locate::new(id(2), Beat::ZERO, 1, Frame::ZERO, None);
    /// locate.report(0, Some(id(1)))?;
    /// assert_eq!(locate.waiting(), 1);
    /// assert_eq!(locate.report(1, None), Err(NoSuchClip(1)));
    /// # Ok::<(), NoSuchClip>(())
    /// ```
    pub fn report(&mut self, clip: usize, prepared: Option<LocateId>) -> Result<(), NoSuchClip> {
        let ready = self.ready.get_mut(clip).ok_or(NoSuchClip(clip))?;
        let now = prepared == Some(self.id);
        match (*ready, now) {
            (false, true) => self.waiting -= 1,
            (true, false) => self.waiting += 1,
            _ => {}
        }
        *ready = now;
        Ok(())
    }

    /// Returns why to start playing on frame `now`, or `None` to keep waiting.
    ///
    /// # Examples
    ///
    /// With a limit of 100 frames and a clip that never reports:
    ///
    /// ```
    /// use core::num::NonZeroU64;
    /// use tutti_timeline::{Locate, LocateId, Roll};
    /// use tutti_units::{Beat, Frame, Samples};
    ///
    /// let limit = Some(Samples::new(100));
    /// let id = LocateId::new(NonZeroU64::MIN);
    /// let locate = Locate::new(id, Beat::ZERO, 1, Frame::ZERO, limit);
    /// assert_eq!(locate.poll(Frame::new(99)), None);
    /// assert_eq!(locate.poll(Frame::new(100)), Some(Roll::BoundPassed));
    /// ```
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
