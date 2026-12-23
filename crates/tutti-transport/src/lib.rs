//! The playback state of an audio timeline, and the state machine that changes it.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod at;

pub use at::At;
