//! The playback state of an audio timeline, and the state machine that changes it.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod at;
mod grid;
mod loop_region;
mod transport;

pub use at::At;
pub use loop_region::{InvalidLoop, LoopRegion, LoopTooShort};
pub use transport::{Jumped, Jumps, NotFinite, PlayState, Playback, Position, Transport};
