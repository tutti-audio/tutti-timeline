//! The playback state of an audio timeline as plain values, and the sans-IO state machine that
//! changes it on exact frames.
//!
//! - [`Transport`] is a snapshot: the tempo map, meter map, rate, [`Playback`], loop and
//!   [`Jumps`] count. It reads the [`Position`] and the [`GridPosition`] at any frame, the next
//!   frame of a beat or a grid line, and the jumps of a span, without allocating.
//! - [`Run`]s are a span cut where the position stops moving evenly, which
//!   [`Transport::runs`] and a [`RunCursor`] give: within one, beats and seconds are linear in
//!   frames.
//! - A [`TimeMap`] is a piecewise-linear map from beats or seconds since an origin to the time
//!   in a source, for a player that warps or follows the tempo.
//! - [`Machine`] queues [`Command`]s, each timed by an [`At`], and makes the snapshots. It has no
//!   thread, clock or I/O. A snapshot holds the changes queued after it
//!   ([`Transport::next_change`]), so that readers on different frames all change on the same one.
//! - [`HostTransport`] follows a host that says where it is at each block, as a plugin's does,
//!   in place of a [`Machine`].
//! - A [`Locate`] gathers which players are prepared for a new position, and says when to
//!   roll.
//!
//! Frames are the engine's: [`Frame`](tutti_units::Frame) counts what has been rendered, at the
//! snapshot's rate. Beats become frames through [`tutti_tempo`]'s map, and bars are
//! [`tutti_music`]'s. The three crates whose types these signatures name are re-exported.
//!
//! # Features
//!
//! Off by default (`default = []`). The crate is `no_std` with `alloc` and has no `unsafe`
//! code.
//!
//! - `serde`: `Serialize`/`Deserialize` on [`At`], [`LoopRegion`], [`TimeMap`] and its slopes,
//!   each read back through its own check, and on [`StopMode`].
#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

mod at;
mod command;
mod grid;
mod host;
mod locate;
mod loop_region;
mod machine;
mod runs;
mod time_map;
mod transport;

pub use tutti_music;
pub use tutti_tempo;
pub use tutti_units;

pub use at::At;
pub use command::{Command, CommandError, CommandId, CommandResult, FinishedCommand, StopMode};
pub use host::{HostPosition, HostSnapshot, HostTransport};
pub use locate::{Locate, NoSuchClip, Roll};
pub use loop_region::{InvalidLoop, LoopRegion, LoopTooShort};
pub use machine::{Machine, Queued};
pub use runs::{Run, RunCursor, Runs};
pub use time_map::{SecondsPerBeat, SecondsPerSecond, Segment, TimeAxis, TimeMap, TimeMapError};
pub use transport::{
    GridPosition, Jumped, Jumps, Locates, NotFinite, PlayState, Playback, Position, Transport,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
