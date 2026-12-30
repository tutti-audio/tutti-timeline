use crate::at::is_grid;
use crate::grid::{LINE_TOLERANCE, line_after, line_at_or_before};
use crate::loop_region::{LoopRegion, LoopTooShort};
use alloc::sync::Arc;
use core::num::NonZeroU64;
use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering};
use tutti_music::{BarPosition, MeterMap};
use tutti_tempo::{FRAME_TOLERANCE, TempoMap, TempoView, first_frame_at_or_after};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, FramesPerBeat, SampleRate, Samples, Seconds};

/// Whether the song is playing or stopped, and where.
///
/// This is the stored state. To read the position at a frame, use [`Transport::position_at`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Playback {
    /// The position stays on `beat`.
    Stopped {
        /// The position, in beats from the start of the song.
        beat: Beat,
    },
    /// The position is `from` on frame `since`, and moves at the tempo after that.
    Playing {
        /// The frame playback counts from. Earlier frames read the same as this one.
        since: Frame,
        /// The position on frame `since`.
        from: Beat,
    },
}

/// Playing or stopped, as a [`Position`] reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PlayState {
    /// The position does not move.
    Stopped,
    /// The position moves with the frames.
    Playing,
}

/// A count of the times the position has jumped: every seek and every loop wrap adds one.
///
/// Keep the last count you read. When a new one differs, whatever you carried over from the old
/// position no longer follows: a sounding note, a filter's state, audio read ahead.
///
/// # Examples
///
/// A seek adds one:
///
/// ```
/// use tutti_timeline::{At, Command, Jumps, Machine};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_timeline::Transport;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport =
/// #     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
///
/// let mut machine = Machine::new(transport);
/// let before = machine.transport().position_at(Frame::ZERO).jumps;
///
/// let seek = Command::Seek { to: Beat::new(8.0), at: At::NextBlock };
/// machine.command(seek, Frame::ZERO)?;
/// machine.advance(Frame::ZERO);
///
/// let after = machine.transport().position_at(Frame::ZERO).jumps;
/// assert_eq!(before, Jumps::new(0));
/// assert_eq!(after.get(), before.get() + 1);
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Jumps(u64);

impl Jumps {
    /// Creates a count of `jumps`.
    ///
    /// See [`Jumps`](Self#examples) for an example.
    #[must_use]
    pub const fn new(jumps: u64) -> Self {
        Self(jumps)
    }

    /// Returns the count.
    ///
    /// See [`Jumps`](Self#examples) for an example.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The count `more` jumps later. It wraps: only a difference is read.
    pub(crate) fn after(self, more: u64) -> Self {
        Self(self.0.wrapping_add(more))
    }
}

/// Says which move of the position a transport is after. A move is a seek, or a stop that
/// changes the position. A loop wrap is none.
///
/// A player that prepares before playback starts reports the id it is ready for, and another id
/// means the position has moved since. See [`Locate`](crate::Locate). Equal or not is all an id
/// says: ids have no order, and do not count the moves. No id is zero, so that a reader can keep
/// zero for none. The position a [`Transport`] starts with has the id 1.
///
/// # Queued moves
///
/// A snapshot shows the id of each move still [to come](Transport::next_change). One
/// [`Machine`](crate::Machine) gives a move the same id for as long as it is of the same command
/// and goes to the same beat: however the queue changes round it, as its frame moves, and once it
/// is applied. A move to another beat, as a stop that [returns](crate::StopMode::ReturnToStart)
/// can make while it waits, has another id. If the move comes back to a beat it had before, it has
/// the id it had there, or a new one if there were many beats in between. No id is used for two moves of a machine, a cancelled
/// command's included. A new `Machine` made from a transport numbers on from the id in it, so it can
/// use an id that the machine before it also gave. Compare ids of one machine only.
///
/// # Examples
///
/// A seek makes a move:
///
/// ```
/// use tutti_timeline::{At, Command, Machine};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_timeline::Transport;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport =
/// #     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
///
/// let mut machine = Machine::new(transport);
/// let before = machine.transport().locate_id();
///
/// let seek = Command::Seek { to: Beat::new(8.0), at: At::NextBlock };
/// machine.command(seek, Frame::ZERO)?;
/// let queued = machine.transport().at(Frame::ZERO).locate_id();
/// machine.advance(Frame::ZERO);
///
/// assert_eq!(before.get().get(), 1);
/// assert_ne!(queued, before);
/// assert_eq!(machine.transport().locate_id(), queued);
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocateId(NonZeroU64);

impl LocateId {
    /// The id of the position a transport starts with.
    const FIRST: Self = Self(NonZeroU64::MIN);

    /// Creates the id `id`.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroU64;
    /// use tutti_timeline::LocateId;
    ///
    /// let id = NonZeroU64::new(7).unwrap();
    /// assert_eq!(LocateId::new(id).get(), id);
    /// ```
    #[must_use]
    pub const fn new(id: NonZeroU64) -> Self {
        Self(id)
    }

    /// Returns the number of the id.
    ///
    /// See [`new`](Self::new) for an example.
    #[must_use]
    pub const fn get(self) -> NonZeroU64 {
        self.0
    }

    /// The id after this one. It wraps: only equality is read.
    pub(crate) fn next(self) -> Self {
        self.0.checked_add(1).map_or(Self::FIRST, Self)
    }
}

/// A change queued after a snapshot: the frame it takes effect on, and the snapshot from there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Change {
    pub(crate) frame: Frame,
    pub(crate) transport: Transport,
}

/// Where the song is on one frame, as [`Transport::position_at`] reads it.
///
/// Only a transport makes one. With the `serde` feature it can be written and read back, to
/// show the position in another process.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Position {
    /// The frame this is the position of.
    pub frame: Frame,
    /// The position in beats. Once playback has gone round a loop, it is inside the loop.
    pub beat: Beat,
    /// The tempo there, in beats per minute.
    pub tempo: Bpm,
    /// The bar that `beat` is in, and the place within it.
    pub bar: BarPosition,
    /// Playing or stopped.
    pub state: PlayState,
    /// The jumps up to and including this frame.
    pub jumps: Jumps,
}

/// A place on a grid of evenly spaced lines, such as sixteenth notes.
///
/// [`Transport::grid_position_of`] gives it for a beat, and [`Transport::grid_position_at`] for
/// a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridPosition {
    /// The number of the last line reached.
    pub index: i64,
    /// How far past that line, as a part of the grid's length, in `0.0..1.0`. Exactly 0 on the
    /// line.
    pub fraction: f64,
}

/// The most jump frames [`Jumped`] lists.
const LISTED: usize = 4;

/// The frames in a span where the position jumps, from [`Transport::jumps_between`].
///
/// It lists the first few and counts all of them. A span no longer than the largest block has at
/// most one loop wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jumped {
    frames: [Frame; LISTED],
    listed: usize,
    total: u64,
}

impl Jumped {
    /// The most frames that [`frames`](Self::frames) lists.
    pub const CAPACITY: usize = LISTED;

    /// Returns the first [`CAPACITY`](Self::CAPACITY) jump frames, in order.
    #[must_use]
    pub fn frames(&self) -> &[Frame] {
        &self.frames[..self.listed]
    }

    /// Returns how many jumps the span has, listed or not.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }

    fn push(&mut self, frame: Frame) {
        if self.listed < LISTED {
            self.frames[self.listed] = frame;
            self.listed += 1;
        }
    }
}

/// A position in beats that is NaN or infinite, refused by [`Transport::with_playback`].
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error("a playback's beat must be finite, not {}", .0.get())]
pub struct NotFinite(pub Beat);

/// A snapshot of the playback state: what you read to find where the song is on a frame.
///
/// It holds the tempo, the time signatures, the sample rate, whether the song plays, the loop and
/// a count of jumps. A snapshot never changes. A [`Machine`](crate::Machine) makes the next one.
/// Creating one allocates, and reading it does not.
///
/// # Examples
///
/// A playing song with a loop of four beats, which wraps after 96 000 frames:
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{LoopRegion, Playback, Transport};
/// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
/// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(playing)?
///     .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(4.0)))?;
///
/// assert_eq!(transport.position_at(Frame::new(95_999)).jumps.get(), 0);
/// assert_eq!(transport.position_at(Frame::new(96_000)).beat, Beat::ZERO);
/// assert_eq!(transport.position_at(Frame::new(96_000)).jumps.get(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Changes still to come
///
/// A snapshot also lists the changes queued after it, each with its frame. So one snapshot is
/// enough for readers that are on different frames, and all of them change on the same frame.
///
/// [`at`](Self::at) returns the transport in force on a frame, and
/// [`next_change`](Self::next_change) the next change. **Every other method reads the snapshot as
/// if nothing were queued.**
///
/// While playing, a snapshot answers from the frame playback counts from. It reads an earlier
/// frame as that one.
///
/// # Loops
///
/// Playback that starts before the end of a loop goes back to its start on reaching the end.
/// Playback that starts at or after the end plays on.
///
/// Each time round lasts exactly as long as the loop, not rounded to whole frames, so loops do
/// not drift. Wrap number k is on the first frame at or after its exact time. That frame reads
/// the loop's start, or less than one frame past it.
///
/// A loop shorter than the largest block is refused ([`LoopTooShort`]), so one block holds at
/// most one wrap.
///
/// # Far frames
///
/// Past frame 2^53, about 5900 years at 48 kHz, an `f64` does not tell one frame from the next.
/// Positions there are rounded by more than a frame. Every call still returns, and a frame that is
/// searched for is never before the one the search starts from.
#[derive(Clone, Debug, PartialEq)]
pub struct Transport {
    tempo: Arc<TempoMap>,
    meter: Arc<MeterMap>,
    rate: SampleRate,
    max_block: Samples,
    playback: Playback,
    loop_region: Option<LoopRegion>,
    /// The jumps before anything this snapshot plays.
    jumps: Jumps,
    /// The frame of the last jump that made this snapshot.
    jumped_at: Option<Frame>,
    /// The frame it last started to play from stopped.
    rolled_at: Option<Frame>,
    locate_id: LocateId,
    /// The changes that made this snapshot.
    changes: u64,
    /// The frame of the last of them, and how many came on frames before it.
    last_change: Option<(Frame, u64)>,
    next: Option<Arc<Change>>,
    revision: UncomparedRevision,
}

/// What a transport has counted, as plain data.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Counts {
    jumps: u64,
    locate_id: u64,
    changes: u64,
    jumped_at: u64,
    rolled_at: u64,
    last_change_at: u64,
    changes_before_last: u64,
    /// Which of the frames there are: a bit each.
    known: u64,
}

impl Counts {
    const JUMPED: u64 = 1;
    const ROLLED: u64 = 1 << 1;
    const CHANGED: u64 = 1 << 2;
}

/// The laps of a loop, in frames after the frame playback counts from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Laps {
    /// To the first wrap.
    first: f64,
    /// Of each lap after it.
    length: f64,
}

impl Laps {
    /// The offset of the k-th wrap, `k` from 1.
    pub(crate) fn wrap(self, k: u64) -> u64 {
        frames_up_to(self.first + (k - 1) as f64 * self.length)
    }

    /// The offset of the first frame of lap `k`, `k` from 1, with its fraction.
    pub(crate) fn start(self, k: u64) -> f64 {
        self.first + (k - 1) as f64 * self.length
    }

    /// How many wraps are at or before the offset `u`.
    pub(crate) fn wraps(self, u: u64) -> u64 {
        if u < self.wrap(1) {
            return 0;
        }
        let guess = libm::floor((u as f64 - self.first + FRAME_TOLERANCE) / self.length);
        let mut k = (guess as u64).saturating_add(1);
        // The quotient is within a rounding step of the answer, which `wrap` decides.
        for _ in 0..2 {
            if k > 1 && self.wrap(k) > u {
                k -= 1;
            }
        }
        for _ in 0..2 {
            if self.wrap(k + 1) <= u {
                k += 1;
            }
        }
        k
    }
}

/// [`first_frame_at_or_after`] for a distance that is not behind.
fn frames_up_to(frames: f64) -> u64 {
    first_frame_at_or_after(frames).max(0) as u64
}

/// A playing position: the frame it counts from, the beat there, and the loop it may wrap in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Anchor {
    pub(crate) since: Frame,
    pub(crate) from: Beat,
    pub(crate) region: Option<LoopRegion>,
}

/// The grid a stopped transport counts on: the song laid on the engine's clock from frame 0,
/// never wrapping.
const FREE: Anchor = Anchor {
    since: Frame::ZERO,
    from: Beat::ZERO,
    region: None,
};

/// A number that tells one edit of the song from another, from [`Transport::revision`].
///
/// Keep it with something you work out from a [`Transport`], such as which part of a file to read.
/// While the number is the same, the song is the same, and what you worked out still holds.
///
/// Compare the numbers of one [`Machine`](crate::Machine), or of one
/// [`HostTransport`](crate::HostTransport) and those restored from it. A clone of a machine or a
/// host counts as another one: after the two go different ways, they can give one number to two
/// songs.
///
/// Every transport you build has a number of its own: with [`Transport::new`], and with
/// [`with_playback`](Transport::with_playback) or [`with_loop`](Transport::with_loop) where they
/// change something. No machine or host gives that number, and no other build in the same program
/// (where a `usize` has 32 bits, until 2^32 builds).
///
/// # Examples
///
/// A seek is a new revision:
///
/// ```
/// use tutti_timeline::{At, Command, Machine, Transport};
/// use tutti_units::{Beat, Frame};
/// # use tutti_music::MeterMap;
/// # use tutti_tempo::TempoMap;
/// # use tutti_units::{Bpm, SampleRate, Samples};
/// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
///
/// let mut machine = Machine::new(transport);
/// let before = machine.transport().revision();
/// machine.command(Command::Seek { to: Beat::new(8.0), at: At::NextBlock }, Frame::ZERO)?;
/// assert_ne!(machine.transport().revision(), before);
/// # Ok::<(), tutti_timeline::CommandError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Revision(NonZeroU64);

impl Revision {
    /// Returns the revision of a transport with `changes` changes before it.
    fn from_change_count(changes: u64) -> Option<Self> {
        NonZeroU64::new(changes.saturating_add(1)).map(Self)
    }

    /// Returns a number for a transport that was built, which no other call returns. Its top bit
    /// is set, which no count of changes comes to.
    fn for_built_transport() -> Option<Self> {
        // `AtomicUsize`, as not every target has 64 bits: with 32, the numbers come round after
        // 2^32 builds.
        static BUILDS: AtomicUsize = AtomicUsize::new(0);
        let build = BUILDS.fetch_add(1, Ordering::Relaxed) as u64;
        NonZeroU64::new(1 << 63 | build).map(Self)
    }

    /// Returns the number, to keep where only an integer fits, such as an atomic.
    ///
    /// It is never 0, so 0 can stand for no revision.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_timeline::Transport;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let revision = transport.revision().expect("a whole song");
    /// assert_ne!(revision.get(), 0);
    /// ```
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    pub(crate) fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// The revision of a snapshot, which is no part of the song: two snapshots that differ only in it
/// are equal.
#[derive(Clone, Copy, Debug)]
struct UncomparedRevision(Option<Revision>);

impl PartialEq for UncomparedRevision {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Transport {
    /// Returns which edit of the song this snapshot has, or `None` if it is not the whole song.
    ///
    /// Two snapshots with one number are the same song at different times, if they are of one
    /// machine or one host, or were built: see [`Revision`].
    ///
    /// A [`Machine`](crate::Machine) makes a new number when a command, a cancellation or a
    /// postponement changes what its snapshot plays. A queued command that comes due makes none,
    /// and the snapshots queued in this one, which [`at`](Self::at) returns, have the same number.
    /// A [`HostTransport`](crate::HostTransport) makes a new one for each
    /// [change](Self::change_count) that the host reports.
    ///
    /// A transport that you build with [`new`](Self::new), or change with a builder, has a number of
    /// its own.
    ///
    /// Three snapshots have none. One cut by [`until`](Self::until) that left out something that
    /// waited is the first. The other two are songs that a machine keeps apart from its snapshot:
    /// the transport of a [`CommandStep`](crate::CommandStep), and the one that
    /// [`Machine::transport_at`](crate::Machine::transport_at) returns for a frame before the last
    /// change.
    ///
    /// `==` does not compare revisions.
    ///
    /// # Examples
    ///
    /// A play that waits keeps the number when its frame comes, and a cut before it has none:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::Frame(Frame::new(600)) }, Frame::ZERO)?;
    /// let queued = machine.transport().revision();
    /// assert_eq!(machine.transport().until(Frame::new(512)).revision(), None);
    ///
    /// machine.advance(Frame::new(600));
    /// assert_eq!(machine.transport().revision(), queued);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision.0
    }

    /// Drops the queued changes of a transport that a builder method returns, and numbers it
    /// anew if that or the method changed the song.
    fn finish_build(&mut self, is_changed: bool) {
        let is_queue_dropped = self.next.take().is_some();
        if is_changed || is_queue_dropped || self.revision.0.is_none() {
            self.revision = UncomparedRevision(Revision::for_built_transport());
        }
    }

    /// Gives this snapshot and every one queued in it the same revision.
    pub(crate) fn set_revision(&mut self, revision: Option<Revision>) {
        self.revision = UncomparedRevision(revision);
        if let Some(change) = &mut self.next {
            Arc::make_mut(change).transport.set_revision(revision);
        }
    }

    /// Numbers a snapshot with nothing queued by its changes, as a host's is.
    pub(crate) fn take_revision_from_change_count(&mut self) {
        self.revision = UncomparedRevision(Revision::from_change_count(self.changes));
    }

    fn count_queued_changes(&self) -> usize {
        self.next_change()
            .map_or(0, |(_, next)| 1 + next.count_queued_changes())
    }

    /// Creates a transport stopped on beat 0, with no loop.
    ///
    /// It has a [revision](Self::revision) of its own, which no other transport you build has.
    ///
    /// `rate` is the sample rate, in frames per second. `max_block` is the most frames your program
    /// renders at once, which is also the shortest a loop may be.
    ///
    /// # Examples
    ///
    /// Stopped on beat 0:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{Playback, Transport};
    /// use tutti_units::{Beat, Bpm, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport =
    ///     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// assert_eq!(transport.playback(), Playback::Stopped { beat: Beat::ZERO });
    /// assert_eq!(transport.loop_region(), None);
    /// ```
    #[must_use]
    pub fn new(tempo: TempoMap, meter: MeterMap, rate: SampleRate, max_block: Samples) -> Self {
        Self {
            tempo: Arc::new(tempo),
            meter: Arc::new(meter),
            rate,
            max_block,
            playback: Playback::Stopped { beat: Beat::ZERO },
            loop_region: None,
            jumps: Jumps::default(),
            jumped_at: None,
            rolled_at: None,
            locate_id: LocateId::FIRST,
            changes: 0,
            last_change: None,
            next: None,
            revision: UncomparedRevision(Revision::for_built_transport()),
        }
    }

    /// Returns this transport with `playback` in place of its current state.
    ///
    /// Queued changes are dropped, and no jump is counted. A playing state starts its
    /// [`roll_frame`](Self::roll_frame) at its `since`. A [`Machine`](crate::Machine) is the usual
    /// way to change a transport; this sets one up directly.
    ///
    /// If this changes something, what you get has a [revision](Self::revision) of its own. If it
    /// changes nothing, it keeps the number, and gets one if it had none.
    ///
    /// # Errors
    ///
    /// Returns [`NotFinite`] if the beat is NaN or infinite.
    ///
    /// # Examples
    ///
    /// Start from beat 8, and see a beat that is not a number refused:
    ///
    /// ```
    /// use tutti_timeline::{Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::new(8.0) };
    /// let transport = transport.with_playback(playing)?;
    /// assert_eq!(transport.position_at(Frame::new(24_000)).beat, Beat::new(9.0));
    ///
    /// let nowhere = Playback::Stopped { beat: Beat::new(f64::NAN) };
    /// assert!(transport.with_playback(nowhere).is_err());
    /// # Ok::<(), tutti_timeline::NotFinite>(())
    /// ```
    pub fn with_playback(mut self, playback: Playback) -> Result<Self, NotFinite> {
        let (Playback::Stopped { beat } | Playback::Playing { from: beat, .. }) = playback;
        if !beat.get().is_finite() {
            return Err(NotFinite(beat));
        }
        let rolled_at = match playback {
            Playback::Stopped { .. } => None,
            Playback::Playing { since, .. } => Some(since),
        };
        let is_changed = self.playback != playback || self.rolled_at != rolled_at;
        self.playback = playback;
        self.rolled_at = rolled_at;
        self.finish_build(is_changed);
        Ok(self)
    }

    /// Returns this transport with the loop `region`, or with none.
    ///
    /// Queued changes are dropped.
    ///
    /// If this changes something, what you get has a [revision](Self::revision) of its own. If it
    /// changes nothing, it keeps the number, and gets one if it had none.
    ///
    /// # Errors
    ///
    /// Returns [`LoopTooShort`] if the loop lasts fewer frames than the largest block, at this
    /// tempo and sample rate, or fewer than one frame.
    ///
    /// # Examples
    ///
    /// At 120 BPM a loop of a hundredth of a beat lasts 240 frames, less than a block of 512:
    ///
    /// ```
    /// use tutti_timeline::{LoopRegion, Transport};
    /// use tutti_units::Beat;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let tiny = LoopRegion::new(Beat::ZERO, Beat::new(0.01));
    /// assert!(transport.with_loop(tiny).is_err());
    /// ```
    pub fn with_loop(mut self, region: Option<LoopRegion>) -> Result<Self, LoopTooShort> {
        if let Some(region) = region {
            self.check_loop(&self.tempo, region)?;
        }
        let is_changed = self.loop_region != region;
        self.loop_region = region;
        self.finish_build(is_changed);
        Ok(self)
    }

    /// Whether `region` is long enough under `tempo`.
    pub(crate) fn check_loop(
        &self,
        tempo: &TempoMap,
        region: LoopRegion,
    ) -> Result<(), LoopTooShort> {
        let frames = self.frames(&mut tempo.view(self.rate), region.start(), region.end());
        let bound = self.max_block.get().max(1) as f64;
        if frames >= bound - FRAME_TOLERANCE {
            Ok(())
        } else {
            Err(LoopTooShort {
                region,
                max_block: self.max_block,
            })
        }
    }

    /// Returns the tempo map.
    #[must_use]
    pub fn tempo_map(&self) -> &TempoMap {
        &self.tempo
    }

    /// Returns the meter map.
    #[must_use]
    pub fn meter_map(&self) -> &MeterMap {
        &self.meter
    }

    /// Returns the sample rate that the frames are counted at.
    #[must_use]
    pub fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    /// Returns the largest block, which is also the shortest a loop may be.
    #[must_use]
    pub fn max_block(&self) -> Samples {
        self.max_block
    }

    /// Returns whether the song is playing or stopped, and from where.
    #[must_use]
    pub fn playback(&self) -> Playback {
        self.playback
    }

    /// Returns the frame on which playing last started from stopped, or `None` while stopped.
    ///
    /// Unlike the `since` of [`Playback::Playing`], a seek, a loop change, a tempo change and a
    /// loop wrap leave it where it is. So what counts from it does not depend on what happened
    /// since, such as the grid of [`runs`](Self::runs) in a tempo ramp.
    ///
    /// # Examples
    ///
    /// A seek moves `since` and leaves the roll frame:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::NextBlock }, Frame::new(100))?;
    /// let seek = Command::Seek { to: Beat::new(8.0), at: At::Frame(Frame::new(900)) };
    /// machine.command(seek, Frame::new(100))?;
    /// machine.advance(Frame::new(900));
    /// assert_eq!(machine.transport().roll_frame(), Some(Frame::new(100)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn roll_frame(&self) -> Option<Frame> {
        self.rolled_at
    }

    /// Returns the id of the last move of the position. See [`LocateId`].
    ///
    /// # Examples
    ///
    /// A loop wrap is a jump and no move:
    ///
    /// ```
    /// use tutti_timeline::{LoopRegion, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let playing = Playback::Playing { since: Frame::ZERO, from: Beat::ZERO };
    /// let transport = transport
    ///     .with_playback(playing)?
    ///     .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(4.0)))?;
    /// // One wrap, and nothing was moved on purpose.
    /// assert_eq!(transport.position_at(Frame::new(96_000)).jumps.get(), 1);
    /// assert_eq!(transport.locate_id().get().get(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn locate_id(&self) -> LocateId {
        self.locate_id
    }

    /// Returns how many changes made this snapshot.
    ///
    /// The [`Machine`](crate::Machine) counts them from the transport it was given. Commands
    /// applied on one frame count one each. Those that change nothing do not count.
    ///
    /// # Examples
    ///
    /// A play while playing changes nothing, so it does not count:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let play = Command::Play { at: At::NextBlock };
    /// machine.command(play.clone(), Frame::ZERO)?;
    /// machine.command(play, Frame::ZERO)?;
    /// machine.advance(Frame::ZERO);
    /// assert_eq!(machine.transport().change_count(), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn change_count(&self) -> u64 {
        self.changes
    }

    /// Returns how many changes come before frame `frame`, both applied and queued.
    ///
    /// Use it to find out whether you heard of a change too late. Suppose you rendered the frames
    /// before `frame` under one count, and a later snapshot gives a higher one: a change came late.
    /// An equal count does not prove that nothing came late, because a late change can leave a
    /// queued one with nothing to change.
    ///
    /// Of the frames that applied changes came on, only the last is kept, and earlier changes count
    /// as before `frame`. So the answer is exact from the frame the
    /// [`Machine`](crate::Machine) has [advanced](crate::Machine::advance) to. Every reader has
    /// rendered at least that far.
    ///
    /// # Examples
    ///
    /// A play on frame 480 is not before frame 480:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    ///
    /// let now = Frame::new(480);
    /// machine.command(Command::Play { at: At::NextBlock }, now)?;
    /// let playing = machine.advance(now).unwrap();
    /// assert_eq!(playing.changes_before(now), 0);
    /// assert_eq!(playing.changes_before(Frame::new(481)), 1);
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn changes_before(&self, frame: Frame) -> u64 {
        let before = self.at(Frame::new(frame.get().saturating_sub(1)));
        match before.last_change {
            Some((on, earlier)) if on >= frame => earlier,
            _ => before.changes,
        }
    }

    /// Returns the next queued change: its frame, and the transport from that frame on.
    ///
    /// Returns `None` when nothing queued has a frame and changes anything. A change can be of any
    /// kind: a start, stop, seek, loop, tempo or meter. Commands that take effect on the same frame
    /// make one change. The returned transport lists the change after it.
    ///
    /// A command waiting for a beat or line that playback never reaches has no frame, and is not
    /// listed.
    ///
    /// # Examples
    ///
    /// A seek queued for frame 500 is in the snapshot before it happens:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(transport);
    /// let seek = Command::Seek { to: Beat::new(8.0), at: At::Frame(Frame::new(500)) };
    /// let transport = machine.command(seek, Frame::ZERO)?.transport.unwrap();
    ///
    /// assert_eq!(transport.position_at(Frame::new(499)).beat, Beat::ZERO);
    /// let (frame, after) = transport.next_change().unwrap();
    /// assert_eq!(frame, Frame::new(500));
    /// assert_eq!(after.position_at(frame).beat, Beat::new(8.0));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn next_change(&self) -> Option<(Frame, &Self)> {
        self.next
            .as_deref()
            .map(|change| (change.frame, &change.transport))
    }

    /// Returns the transport in force on frame `frame`, taking queued changes into account.
    ///
    /// That is this one, or the one made by the last queued change on or before `frame`. See
    /// [`next_change`](Self::next_change). Call it before reading a position from a snapshot that
    /// may have changes queued.
    ///
    /// # Examples
    ///
    /// Before and after a queued seek:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let seek = Command::Seek { to: Beat::new(8.0), at: At::Frame(Frame::new(500)) };
    /// machine.command(seek, Frame::ZERO)?;
    /// let transport = machine.transport();
    ///
    /// let beat = |frame| transport.at(frame).position_at(frame).beat;
    /// assert_eq!(beat(Frame::new(499)), Beat::ZERO);
    /// assert_eq!(beat(Frame::new(500)), Beat::new(8.0));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn at(&self, frame: Frame) -> &Self {
        let mut transport = self;
        // There are at most `Machine::CAPACITY` changes.
        while let Some((on, next)) = transport.next_change() {
            if on > frame {
                break;
            }
            transport = next;
        }
        transport
    }

    /// Returns this snapshot with only the queued changes before frame `frame`.
    ///
    /// Use it while the first frame a command can take effect on moves on, as when the latency
    /// of an audio graph grows: your readers have this snapshot, you make the change, and
    /// [`Machine::postpone`](crate::Machine::postpone) moves what was cut off. Give `postpone`
    /// this same `frame` as `computed`. Your readers may render on past it meanwhile, and what
    /// was cut off is played by none of them, so it all has to move.
    ///
    /// It allocates if a change stays queued, so call it from an ordinary thread.
    ///
    /// If it leaves out something that waited, the cut snapshot has no
    /// [revision](Self::revision).
    ///
    /// # Examples
    ///
    /// Readers that render the blocks after frame 512 on the cut snapshot hear no play on
    /// frame 600:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// machine.command(Command::Play { at: At::Frame(Frame::new(600)) }, Frame::ZERO)?;
    ///
    /// let computed = Frame::new(512);
    /// let cut = machine.transport().until(computed);
    /// assert!(!cut.plays_in(computed..Frame::new(1_536)));
    /// machine.postpone(computed, Frame::new(2_000));
    /// assert!(machine.transport().plays_in(Frame::new(2_000)..Frame::new(2_001)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn until(&self, frame: Frame) -> Self {
        let mut cut = self.clone();
        cut.next = self
            .next
            .as_deref()
            .filter(|change| change.frame < frame)
            .map(|change| {
                // There are at most `Machine::CAPACITY` changes.
                Arc::new(Change {
                    frame: change.frame,
                    transport: change.transport.until(frame),
                })
            });
        // A cut snapshot is not the whole song, so it has no revision.
        if cut.count_queued_changes() < self.count_queued_changes() {
            cut.set_revision(None);
        }
        cut
    }

    /// Cuts `span` at the queued changes, and pairs each piece with its transport.
    ///
    /// The pieces come in order and nothing allocates. Use it to render a block that a change falls
    /// in.
    ///
    /// # Examples
    ///
    /// A play on frame 500 splits a block in two:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::{At, Command, Machine, PlayState, Transport};
    /// use tutti_units::{Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let stopped =
    ///     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    /// let mut machine = Machine::new(stopped);
    /// let play = Command::Play { at: At::Frame(Frame::new(500)) };
    /// let transport = machine.command(play, Frame::ZERO)?.transport.unwrap();
    ///
    /// let mut spans = transport.spans(Frame::new(300)..Frame::new(812));
    /// let (before, stopped) = spans.next().unwrap();
    /// assert_eq!(before, Frame::new(300)..Frame::new(500));
    /// assert_eq!(stopped.position_at(before.start).state, PlayState::Stopped);
    /// let (after, playing) = spans.next().unwrap();
    /// assert_eq!(after, Frame::new(500)..Frame::new(812));
    /// assert_eq!(playing.position_at(after.start).state, PlayState::Playing);
    /// assert!(spans.next().is_none());
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    pub fn spans(&self, span: Range<Frame>) -> impl Iterator<Item = (Range<Frame>, &Self)> {
        let mut start = span.start;
        let mut transport = self.at(start);
        core::iter::from_fn(move || {
            if start >= span.end {
                return None;
            }
            let from = start;
            let now = transport;
            start = span.end;
            if let Some((frame, next)) = now.next_change()
                && frame < span.end
            {
                (start, transport) = (frame, next);
            }
            Some((from..start, now))
        })
    }

    /// Returns whether the song plays on any frame of `frames`, taking queued changes into
    /// account.
    ///
    /// A queued change counts from its frame on. A command that was applied is part of the
    /// snapshot. A command that was refused or cancelled is not in it, and neither is a play that a
    /// stop cancels, nor a command that has no frame, such as a seek to a beat while stopped. An
    /// empty range holds no frame, so the answer is `false`.
    ///
    /// Ask it about frames from the last one the [`Machine`](crate::Machine) has
    /// [advanced](crate::Machine::advance) to. For earlier ones, use
    /// [`Machine::spans`](crate::Machine::spans).
    ///
    /// It does not allocate, and looks at [`Machine::CAPACITY`](crate::Machine::CAPACITY) changes
    /// at most.
    ///
    /// # Examples
    ///
    /// A play queued for frame 500:
    ///
    /// ```
    /// use tutti_timeline::{At, Command, Machine, Transport};
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let mut machine = Machine::new(transport);
    /// let play = Command::Play { at: At::Frame(Frame::new(500)) };
    /// machine.command(play, Frame::ZERO)?;
    /// let transport = machine.transport();
    ///
    /// assert!(!transport.plays_in(Frame::ZERO..Frame::new(500)));
    /// assert!(transport.plays_in(Frame::ZERO..Frame::new(501)));
    /// # Ok::<(), tutti_timeline::CommandError>(())
    /// ```
    #[must_use]
    pub fn plays_in(&self, frames: Range<Frame>) -> bool {
        self.spans(frames)
            .any(|(_, transport)| matches!(transport.playback(), Playback::Playing { .. }))
    }

    /// Replaces the id of the last move, which the machine gives.
    pub(crate) fn set_locate_id(&mut self, id: LocateId) {
        self.locate_id = id;
    }

    /// Counts one more change, on `frame`.
    pub(crate) fn count_change(&mut self, frame: Frame) {
        if self.last_change.is_none_or(|(on, _)| on != frame) {
            self.last_change = Some((frame, self.changes));
        }
        self.changes = self.changes.saturating_add(1);
    }

    pub(crate) fn set_next(&mut self, next: Option<Arc<Change>>) {
        self.next = next;
    }

    /// Returns the loop, if one is set.
    #[must_use]
    pub fn loop_region(&self) -> Option<LoopRegion> {
        self.loop_region
    }

    /// Returns where the song is on frame `frame`.
    ///
    /// A stopped transport reads the same on every frame. Queued changes are not applied: go
    /// through [`at`](Self::at) first.
    ///
    /// # Examples
    ///
    /// At 120 BPM and 48 kHz a beat is 24 000 frames:
    ///
    /// ```
    /// use tutti_timeline::{PlayState, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let stopped = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let transport = stopped.with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?;
    /// let position = transport.position_at(Frame::new(120_000));
    /// assert_eq!(position.state, PlayState::Playing);
    /// assert_eq!(position.beat, Beat::new(5.0));
    /// assert_eq!(position.bar.beat_in_bar.get(), 2);
    /// # Ok::<(), tutti_timeline::NotFinite>(())
    /// ```
    #[must_use]
    pub fn position_at(&self, frame: Frame) -> Position {
        let mut view = self.tempo.view(self.rate);
        let (beat, state, wraps) = match self.anchor() {
            None => (self.stopped_beat(), PlayState::Stopped, 0),
            Some(anchor) => {
                let u = frame.get().saturating_sub(anchor.since.get());
                let wraps = self.laps(&mut view, anchor).map_or(0, |l| l.wraps(u));
                let beat = self.beat_at(&mut view, anchor, u as f64);
                (beat, PlayState::Playing, wraps)
            }
        };
        // A beat within the frame tolerance of a line is on it, so the bar and the tempo are
        // those of the line, not of an ulp before it.
        let on = match state {
            PlayState::Stopped => beat,
            PlayState::Playing => {
                let at = view.seconds_at(beat);
                view.beat_at_seconds(at + Seconds::new(FRAME_TOLERANCE / self.rate.get()))
            }
        };
        let here = self.meter.bar_at(beat);
        let there = self.meter.bar_at(on);
        let bar = if here.bar == there.bar && here.beat_in_bar == there.beat_in_bar {
            here
        } else {
            there
        };
        Position {
            frame,
            beat,
            tempo: view.tempo_at(on),
            bar,
            state,
            jumps: self.jumps.after(wraps),
        }
    }

    /// Returns the first frame, `from_frame` or later, on which playback reaches `beat`.
    ///
    /// It follows loop wraps: once this time round has passed the beat, it gives the next one. A
    /// beat in the loop's last frame, too close to the end to have a frame of its own, is reached
    /// on the wrap.
    ///
    /// Returns `None` when playback never gets there:
    ///
    /// - the transport is stopped;
    /// - the beat is behind and no loop returns to it;
    /// - the loop wraps before reaching it;
    /// - the beat is NaN.
    ///
    /// # Examples
    ///
    /// In a loop of four beats, beat 1 comes round every 96 000 frames:
    ///
    /// ```
    /// use tutti_timeline::{LoopRegion, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let stopped = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let transport = stopped
    ///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?
    ///     .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(4.0)))?;
    /// let one = Beat::new(1.0);
    /// assert_eq!(transport.next_frame_at(one, Frame::ZERO), Some(Frame::new(24_000)));
    /// assert_eq!(transport.next_frame_at(one, Frame::new(24_001)), Some(Frame::new(120_000)));
    ///
    /// // Beat 6 is past the end of the loop: playback never gets there.
    /// assert_eq!(transport.next_frame_at(Beat::new(6.0), Frame::ZERO), None);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn next_frame_at(&self, beat: Beat, from_frame: Frame) -> Option<Frame> {
        let anchor = self.anchor()?;
        self.reaches(&mut self.tempo.view(self.rate), anchor, beat, from_frame)
    }

    /// Returns the first frame, `from_frame` or later, on which a line of the grid falls.
    ///
    /// The grid has a line every `grid` beats, such as 0.25 for sixteenth notes in 4/4. Lines are
    /// counted from the last change of time signature, and each change is itself a line. So a grid
    /// as long as a bar gives the bar lines while that signature lasts. A change of signature does
    /// not change `grid`. For bar lines under any meter map use
    /// [`next_bar_frame`](Self::next_bar_frame).
    ///
    /// A stopped transport has no moving position. Its grid is laid on the engine's clock: beat 0
    /// on frame 0, by the tempo map, with no loop. A quantized start from stopped falls on that
    /// grid.
    ///
    /// Returns `None` when `grid` is not a finite length above zero, or no line is ever reached.
    /// That happens in a loop with no line inside it, once earlier lines have passed.
    ///
    /// # Examples
    ///
    /// Sixteenth notes are 6 000 frames apart at 120 BPM and 48 kHz:
    ///
    /// ```
    /// use tutti_timeline::Transport;
    /// use tutti_units::{BeatDuration, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let sixteenth = BeatDuration::new(0.25);
    /// assert_eq!(transport.next_grid_frame(sixteenth, Frame::new(6_001)), Some(Frame::new(12_000)));
    /// // A grid needs a length above zero.
    /// assert_eq!(transport.next_grid_frame(BeatDuration::ZERO, Frame::ZERO), None);
    /// ```
    #[must_use]
    pub fn next_grid_frame(&self, grid: BeatDuration, from_frame: Frame) -> Option<Frame> {
        if !is_grid(grid) {
            return None;
        }
        let mut view = self.tempo.view(self.rate);
        let anchor = self.anchor().unwrap_or(FREE);
        self.next_line(&mut view, anchor, grid, from_frame)
            .map(|(frame, _)| frame)
    }

    /// Returns the first frame, `from_frame` or later, on which a bar line falls.
    ///
    /// The lines are those of [`At::NextBar`](crate::At::NextBar), whose documentation says what a
    /// loop and a stopped transport do to them.
    ///
    /// Returns `None` when no bar line is ever reached: in a loop with none inside it, once earlier
    /// lines have passed. The work grows with the number of meter changes, and nothing allocates.
    ///
    /// # Examples
    ///
    /// A bar of 4/4 is 96 000 frames at 120 BPM and 48 kHz:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::Transport;
    /// use tutti_units::{Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let max_block = Samples::new(512);
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, max_block);
    ///
    /// assert_eq!(transport.next_bar_frame(Frame::new(96_000)), Some(Frame::new(96_000)));
    /// assert_eq!(transport.next_bar_frame(Frame::new(96_001)), Some(Frame::new(192_000)));
    /// ```
    #[must_use]
    pub fn next_bar_frame(&self, from_frame: Frame) -> Option<Frame> {
        let mut view = self.tempo.view(self.rate);
        let anchor = self.anchor().unwrap_or(FREE);
        let here = self.beat_before(&mut view, anchor, from_frame);
        let lap = anchor
            .region
            .map(|region| region.start() - BeatDuration::new(LINE_TOLERANCE));
        // From here and from the start of the next lap: the line found, and the one after it
        // should the first be behind.
        [Some(here), lap]
            .into_iter()
            .flatten()
            .flat_map(|beat| {
                let first = self.meter.next_bar_line(beat);
                // The line past it: the first at or after the next `f64`.
                let past = Beat::new(first.get().next_up());
                [first, self.meter.next_bar_line(past)]
            })
            .filter_map(|line| self.reaches(&mut view, anchor, line, from_frame))
            .min()
    }

    /// Returns where the song position `beat` is on the grid of `grid`.
    ///
    /// The lines are those of [`next_grid_frame`](Self::next_grid_frame), on the song itself. Only
    /// the meter map decides the answer, not the playback or the loop. A beat a rounding step from
    /// a line is on it.
    ///
    /// Returns `None` when `grid` is not a finite length above zero, or `beat` is not finite. The
    /// work grows with the number of meter changes, and nothing allocates.
    ///
    /// # The index
    ///
    /// It counts places in the song, not lines played. Line 0 is on the first meter change, at beat 0.
    /// Each line after adds one, through later changes too, and lines before it are negative. So a
    /// place has one index however playback got there: a wrap or a seek takes the index of the place
    /// it lands on.
    ///
    /// # The fraction
    ///
    /// It is measured in lengths of `grid`. Where a meter change comes less than `grid` after a
    /// line, the fraction stops short of 1: the change is the next line, and reads 0.
    ///
    /// # Examples
    ///
    /// A quarter of the way from line 2 to line 3:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::Transport;
    /// use tutti_units::{Beat, BeatDuration, Bpm, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let max_block = Samples::new(512);
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, max_block);
    ///
    /// let at = transport.grid_position_of(BeatDuration::new(1.0), Beat::new(2.25)).unwrap();
    /// assert_eq!((at.index, at.fraction), (2, 0.25));
    /// ```
    #[must_use]
    pub fn grid_position_of(&self, grid: BeatDuration, beat: Beat) -> Option<GridPosition> {
        (is_grid(grid) && beat.get().is_finite()).then(|| self.line_of(grid, beat).1)
    }

    /// Returns where frame `frame` is on the grid of `grid`.
    ///
    /// While playing, this is [`grid_position_of`](Self::grid_position_of) at the position on that
    /// frame, with one exception. A line usually falls between two frames, so the frame that
    /// [`next_grid_frame`](Self::next_grid_frame) returns reads up to a frame past it. On that
    /// frame, you get the line's index and a fraction of exactly 0.
    ///
    /// A line in the last frame of a loop, with no frame before the wrap, is read on the wrap. That
    /// is unless another line falls on that frame in the new time round.
    ///
    /// A frame before the one playback counts from reads as that one. A stopped transport reads the
    /// grid on the engine's clock, so its answer moves with `frame`. For the place a stopped
    /// transport stays on, pass its beat to [`grid_position_of`](Self::grid_position_of).
    ///
    /// Returns `None` when `grid` is not a finite length above zero. Nothing allocates.
    ///
    /// # Examples
    ///
    /// At 120 BPM, frame 54 000 is a quarter of the way from line 2 to line 3:
    ///
    /// ```
    /// use tutti_music::MeterMap;
    /// use tutti_tempo::TempoMap;
    /// use tutti_timeline::Transport;
    /// use tutti_units::{BeatDuration, Bpm, Frame, SampleRate, Samples};
    ///
    /// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// let max_block = Samples::new(512);
    /// let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, max_block);
    ///
    /// let at = transport.grid_position_at(BeatDuration::new(1.0), Frame::new(54_000)).unwrap();
    /// assert_eq!((at.index, at.fraction), (2, 0.25));
    /// ```
    #[must_use]
    pub fn grid_position_at(&self, grid: BeatDuration, frame: Frame) -> Option<GridPosition> {
        if !is_grid(grid) {
            return None;
        }
        let mut view = self.tempo.view(self.rate);
        let anchor = self.anchor().unwrap_or(FREE);
        let frame = frame.max(anchor.since);
        let u = frame.get() - anchor.since.get();
        let beat = self.beat_at(&mut view, anchor, u as f64);
        let (line, position) = self.line_of(grid, beat);
        match self.next_line(&mut view, anchor, grid, frame) {
            Some((on, reached)) if on == frame => {
                // The line at the position, should it fall on this frame; else the one that
                // does, which the wrap on this frame has left behind.
                let index = if self.reaches(&mut view, anchor, line, frame) == Some(frame) {
                    position.index
                } else {
                    self.line_of(grid, reached).1.index
                };
                Some(GridPosition {
                    index,
                    fraction: 0.0,
                })
            }
            _ => Some(position),
        }
    }

    /// The line of `grid`, which must be a length, in force at `beat`, and where `beat` is past
    /// it.
    fn line_of(&self, grid: BeatDuration, beat: Beat) -> (Beat, GridPosition) {
        let (line, index) = line_at_or_before(&self.meter, grid, beat);
        let past = beat - line;
        let fraction = if past.get() <= LINE_TOLERANCE {
            0.0
        } else {
            past / grid
        };
        (line, GridPosition { index, fraction })
    }

    /// The first frame at or after `from_frame` on which `anchor` reaches a line of `grid`, which
    /// must be a length, and the beat of that line: what every grid query answers from.
    fn next_line(
        &self,
        view: &mut TempoView<'_>,
        anchor: Anchor,
        grid: BeatDuration,
        from_frame: Frame,
    ) -> Option<(Frame, Beat)> {
        let beat = self.beat_before(view, anchor, from_frame);
        let first = line_after(&self.meter, grid, beat);
        // The next line in this lap, the one after it should rounding put the first behind,
        // and the first line of the next lap.
        let lines = [
            Some(first),
            Some(line_after(&self.meter, grid, first)),
            anchor.region.map(|region| {
                let start = region.start() - BeatDuration::new(LINE_TOLERANCE);
                line_after(&self.meter, grid, start)
            }),
        ];
        lines
            .into_iter()
            .flatten()
            .filter_map(|line| Some((self.reaches(view, anchor, line, from_frame)?, line)))
            .min_by_key(|(frame, _)| *frame)
    }

    /// The beat that a line has to be past to be reached at or after `from_frame`: that of the
    /// frame before it.
    fn beat_before(&self, view: &mut TempoView<'_>, anchor: Anchor, from_frame: Frame) -> Beat {
        let before =
            from_frame.get().saturating_sub(anchor.since.get()) as f64 - 1.0 + FRAME_TOLERANCE;
        self.beat_at(view, anchor, before)
    }

    /// Returns the frames in `from..to` on which the position jumps.
    ///
    /// A jump is the seek that made this snapshot, or a loop wrap. A wrap on frame `f` means frame
    /// `f - 1` reads the end of the loop and `f` its start. An empty span has no jumps.
    ///
    /// # Examples
    ///
    /// A loop of four beats wraps once every 96 000 frames:
    ///
    /// ```
    /// use tutti_timeline::{LoopRegion, Playback, Transport};
    /// use tutti_units::{Beat, Frame};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let stopped = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let transport = stopped
    ///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })?
    ///     .with_loop(LoopRegion::new(Beat::ZERO, Beat::new(4.0)))?;
    /// let jumped = transport.jumps_between(Frame::ZERO, Frame::new(200_000));
    /// assert_eq!(jumped.frames(), [Frame::new(96_000), Frame::new(192_000)]);
    ///
    /// // Ten wraps: the first four are listed, and all are counted.
    /// let long = transport.jumps_between(Frame::ZERO, Frame::new(960_001));
    /// assert_eq!((long.frames().len(), long.total()), (4, 10));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn jumps_between(&self, from: Frame, to: Frame) -> Jumped {
        let mut jumped = Jumped {
            frames: [Frame::ZERO; LISTED],
            listed: 0,
            total: 0,
        };
        if to <= from {
            return jumped;
        }
        if let Some(frame) = self.jumped_at.filter(|f| *f >= from && *f < to) {
            jumped.push(frame);
            jumped.total = 1;
        }
        let Some(anchor) = self.anchor() else {
            return jumped;
        };
        let Some(laps) = self.laps(&mut self.tempo.view(self.rate), anchor) else {
            return jumped;
        };
        // Wraps are at least a frame after `since`, so none is at or before offset 0.
        let before = |frame: Frame| match frame.get().saturating_sub(anchor.since.get()) {
            0 => 0,
            u => laps.wraps(u - 1),
        };
        let (passed, reached) = (before(from), before(to));
        jumped.total += reached.saturating_sub(passed);
        for k in (passed + 1..=reached).take(LISTED) {
            let frame = Frame::new(anchor.since.get().saturating_add(laps.wrap(k)));
            // Past 2^53 frames the rounding can put a wrap outside the span.
            jumped.push(frame.clamp(from, Frame::new(to.get() - 1)));
        }
        jumped
    }

    /// Returns how many frames a beat lasts at the tempo on frame `frame`.
    ///
    /// Returns `None` when that number does not fit in an `f64`.
    ///
    /// # Examples
    ///
    /// At 120 BPM and 48 kHz:
    ///
    /// ```
    /// use tutti_timeline::Transport;
    /// use tutti_units::Frame;
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
    ///
    /// let beat = transport.frames_per_beat_at(Frame::ZERO).unwrap();
    /// assert_eq!(beat.get(), 24_000.0);
    /// ```
    #[must_use]
    pub fn frames_per_beat_at(&self, frame: Frame) -> Option<FramesPerBeat> {
        self.position_at(frame).tempo.to_frames_per_beat(self.rate)
    }

    /// Puts `playback` in force from frame `now`, counting a jump there if `jump`.
    ///
    /// The count carries over: the wraps up to `now` are added to it, and a wrap on `now`
    /// itself stays listed as a jump of this frame. Call it before changing the loop or the
    /// tempo map, which those wraps are counted under.
    pub(crate) fn change(&mut self, now: Frame, playback: Playback, jump: bool) {
        let jumps = self.position_at(now).jumps;
        let wrapped = self.jumps_between(now, Frame::new(now.get().saturating_add(1)));
        self.jumps = jumps.after(u64::from(jump));
        if jump {
            self.locate_id = self.locate_id.next();
        }
        if jump || wrapped.total() > 0 {
            self.jumped_at = Some(now);
        } else if matches!(playback, Playback::Playing { .. }) {
            self.jumped_at = None;
        }
        self.rolled_at = match (self.playback, playback) {
            (_, Playback::Stopped { .. }) => None,
            (Playback::Playing { .. }, Playback::Playing { .. }) => self.rolled_at,
            (Playback::Stopped { .. }, Playback::Playing { .. }) => Some(now),
        };
        self.playback = playback;
    }

    /// Counts a wrap on frame `now`, where the [`change`](Self::change) made there took the
    /// position back to the loop's start: a jump, and no locate.
    pub(crate) fn count_wrap(&mut self, now: Frame) {
        self.jumps = self.jumps.after(1);
        self.jumped_at = Some(now);
    }

    /// The frame of the seek that made this snapshot, if it is inside one.
    pub(crate) fn jumped_at(&self) -> Option<Frame> {
        self.jumped_at
    }

    /// The count of jumps before anything this snapshot plays, `wraps` wraps later.
    pub(crate) fn jumps_after(&self, wraps: u64) -> Jumps {
        self.jumps.after(wraps)
    }

    /// Replaces the loop, which the caller has checked.
    pub(crate) fn set_loop(&mut self, region: Option<LoopRegion>) {
        self.loop_region = region;
    }

    /// Replaces the tempo map, which the caller has checked against the loop.
    pub(crate) fn set_tempo(&mut self, tempo: TempoMap) {
        self.tempo = Arc::new(tempo);
    }

    /// Replaces the meter map.
    pub(crate) fn set_meter(&mut self, meter: MeterMap) {
        self.meter = Arc::new(meter);
    }

    /// The tempo map, to change in place: it is cloned first only when another transport shares it.
    pub(crate) fn tempo_mut(&mut self) -> &mut TempoMap {
        Arc::make_mut(&mut self.tempo)
    }

    /// The meter map, to change in place, as [`tempo_mut`](Self::tempo_mut) gives the tempo's.
    pub(crate) fn meter_mut(&mut self) -> &mut MeterMap {
        Arc::make_mut(&mut self.meter)
    }

    pub(crate) fn counts(&self) -> Counts {
        let flag = |set: bool, bit: u64| if set { bit } else { 0 };
        let frame = |frame: Option<Frame>| frame.map_or(0, Frame::get);
        let (last_change_at, changes_before_last) = self.last_change.unwrap_or_default();
        Counts {
            jumps: self.jumps.0,
            locate_id: self.locate_id.get().get(),
            changes: self.changes,
            jumped_at: frame(self.jumped_at),
            rolled_at: frame(self.rolled_at),
            last_change_at: last_change_at.get(),
            changes_before_last,
            known: flag(self.jumped_at.is_some(), Counts::JUMPED)
                | flag(self.rolled_at.is_some(), Counts::ROLLED)
                | flag(self.last_change.is_some(), Counts::CHANGED),
        }
    }

    /// Puts `playback` in force with the counts of the transport `counts` are of.
    pub(crate) fn restore(&mut self, playback: Playback, counts: Counts) {
        let known = |bit: u64, frame: u64| (counts.known & bit != 0).then_some(Frame::new(frame));
        self.playback = playback;
        self.jumps = Jumps(counts.jumps);
        // Zero, as in zeroed counts, is no id.
        self.locate_id = NonZeroU64::new(counts.locate_id).map_or(LocateId::FIRST, LocateId);
        self.changes = counts.changes;
        self.jumped_at = known(Counts::JUMPED, counts.jumped_at);
        self.rolled_at = known(Counts::ROLLED, counts.rolled_at);
        self.last_change = known(Counts::CHANGED, counts.last_change_at)
            .map(|frame| (frame, counts.changes_before_last));
        self.take_revision_from_change_count();
    }

    pub(crate) fn stopped_beat(&self) -> Beat {
        match self.playback {
            Playback::Stopped { beat } => beat,
            Playback::Playing { from, .. } => from,
        }
    }

    pub(crate) fn anchor(&self) -> Option<Anchor> {
        match self.playback {
            Playback::Stopped { .. } => None,
            Playback::Playing { since, from, .. } => Some(Anchor {
                since,
                from,
                region: self.loop_region,
            }),
        }
    }

    /// The frames it takes to play from beat `from` to beat `to` with no jump, with their fraction.
    pub(crate) fn frames_between(&self, from: Beat, to: Beat) -> f64 {
        self.frames(&mut self.tempo.view(self.rate), from, to)
    }

    /// The frames from beat `from` to beat `to`, with their fraction.
    fn frames(&self, view: &mut TempoView<'_>, from: Beat, to: Beat) -> f64 {
        (view.seconds_at(to).get() - view.seconds_at(from).get()) * self.rate.get()
    }

    /// The laps `anchor` wraps in; `None` without a loop, or from at or after its end.
    pub(crate) fn laps(&self, view: &mut TempoView<'_>, anchor: Anchor) -> Option<Laps> {
        let region = anchor.region?;
        let first = self.frames(view, anchor.from, region.end());
        (first > FRAME_TOLERANCE).then(|| Laps {
            first,
            length: self.frames(view, region.start(), region.end()),
        })
    }

    /// The beat `u` frames after the anchor's frame; `u` may be a fraction, or behind it.
    fn beat_at(&self, view: &mut TempoView<'_>, anchor: Anchor, u: f64) -> Beat {
        let laps = self.laps(view, anchor);
        let wraps = laps.map_or(0, |l| l.wraps(libm::floor(u).max(0.0) as u64));
        let (origin, offset) = match (laps, anchor.region) {
            (Some(laps), Some(region)) if wraps > 0 => {
                (region.start(), (u - laps.start(wraps)).max(0.0))
            }
            _ => (anchor.from, u),
        };
        self.beat_from(view, origin, offset)
    }

    /// The beat `offset` frames after the frame that is on `origin`, without wrapping.
    pub(crate) fn beat_from(&self, view: &mut TempoView<'_>, origin: Beat, offset: f64) -> Beat {
        if offset.abs() <= FRAME_TOLERANCE {
            return origin;
        }
        let at = view.seconds_at(origin) + Seconds::new(offset / self.rate.get());
        view.beat_at_seconds(at)
    }

    /// The first frame at or after `from_frame` at which `anchor` reaches `beat`.
    pub(crate) fn reaches(
        &self,
        view: &mut TempoView<'_>,
        anchor: Anchor,
        beat: Beat,
        from_frame: Frame,
    ) -> Option<Frame> {
        if !beat.get().is_finite() {
            return None;
        }
        let at_least = from_frame.get().saturating_sub(anchor.since.get());
        let frame = |u: u64| Frame::new(anchor.since.get().saturating_add(u));
        let ahead = first_frame_at_or_after(self.frames(view, anchor.from, beat));
        let first_pass = u64::try_from(ahead).ok().filter(|u| *u >= at_least);

        let (Some(laps), Some(region)) = (self.laps(view, anchor), anchor.region) else {
            return first_pass.map(frame);
        };
        if beat >= region.end() {
            return None;
        }
        if let Some(u) = first_pass {
            return Some(frame(u));
        }
        if beat < region.start() {
            return None;
        }
        let into = self.frames(view, region.start(), beat);
        let in_lap = |n: u64| frames_up_to(laps.first + (n - 1) as f64 * laps.length + into);
        let guess = libm::floor((at_least as f64 - laps.first - into) / laps.length);
        let mut n = (guess.max(0.0) as u64).saturating_add(1);
        for _ in 0..2 {
            if n > 1 && in_lap(n - 1) >= at_least {
                n -= 1;
            }
        }
        for _ in 0..3 {
            if in_lap(n) < at_least {
                n += 1;
            }
        }
        // Past 2^53 frames the rounding is more than the steps above make good.
        Some(frame(in_lap(n).max(at_least)))
    }
}
