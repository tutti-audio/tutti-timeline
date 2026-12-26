# Contributing to tutti-timeline

## What belongs here

The playback state as plain values, and the machine that makes the next one. It has no thread,
clock, I/O or wait. The conversions between beats and frames belong to
[tutti-tempo](https://github.com/tutti-audio/tutti-units), and bars to
[tutti-music](https://github.com/tutti-audio/tutti-units). This crate builds on them.

## Checks

```bash
cargo fmt --all --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo clippy --all-targets --no-default-features --locked -- -D warnings
cargo test --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
cargo deny check
ci/check-revisions.sh Cargo.lock
ci/check-revisions-test.sh
```

`.github/workflows/ci.yml` also builds for `wasm32-unknown-unknown`, `x86_64-unknown-none` and
`thumbv7em-none-eabihf`, with no features and with all of them. The last of these has no std and
no 64-bit atomics, so keep both out. CI checks the lower bound of each dependency and the list
of files in the package, too.

The README's Rust example is compiled and run by `cargo test`.

## Dependencies

The sibling tutti-audio repositories are git dependencies, pinned by revision. `Cargo.lock`
takes one revision of each repository, or the types do not unify; `ci/check-revisions.sh`
checks it.

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## Releasing

The sibling crates are git dependencies until they are published, and crates.io refuses a
crate with a git dependency, so tutti-rt's and tutti-units' crates are published first.
