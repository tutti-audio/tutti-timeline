//! The transport's frame figures, over constructed frames only. The binary installs
//! `AllocDisabler`, so an allocation inside an `assert_no_alloc` closure aborts.

#[global_allocator]
static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

mod common;

mod applies_at;
mod bar;
mod cancel;
mod finished;
mod grid;
mod history;
mod host;
mod locate;
mod loops;
mod machine;
mod meter;
mod no_alloc;
mod queued;
mod ranges;
mod reading;
mod runs;
#[cfg(feature = "serde")]
mod serde;
mod time_map;
