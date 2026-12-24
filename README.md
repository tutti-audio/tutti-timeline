# tutti-timeline

[![CI](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)

The playback state of an audio timeline, and the state machine that changes it: where the song
is at a frame, and play, stop, seek, loop and tempo changes that take effect on exact frames.

One crate, [`tutti-timeline`](crates/tutti-timeline), `no_std` with `alloc`; its
[README](crates/tutti-timeline/README.md) has a worked example and lists what is not there
yet.

It builds for `thumbv7em-none-eabihf`, a target with no 64-bit atomics and no std, with its features and without them. CI checks it.

## What belongs here

The playback state as plain values and the sans-IO machine that makes the next one: no thread,
clock, I/O or wait. The conversions between beats and frames are
[tutti-tempo](https://github.com/tutti-audio/tutti-units)'s and bars are
[tutti-music](https://github.com/tutti-audio/tutti-units)'s; this crate builds on them.

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## Releasing

The sibling crates are git dependencies until they are published, and crates.io refuses a
crate with a git dependency, so tutti-rt's and tutti-units' crates are published first.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
