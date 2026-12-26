# tutti-timeline

[![CI](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-timeline/blob/main/Cargo.toml)

The playback state of an audio timeline, and the state machine that changes it: where the song
is at a frame, and play, stop, seek, loop and tempo changes that take effect on exact frames.

A sequencer, a looper and a meter display all ask the same question of a different frame:
where is the song? [`Transport`] is a snapshot that answers it (beat, tempo, bar, whether it
plays, and how often the position has jumped) for any frame, without allocating. [`Machine`]
takes commands that say when they take effect ([`At`]: a frame, a beat, the next bar, the
next block) and makes the next snapshot when the caller reaches that frame.

Inside a plugin the host decides instead: [`HostTransport`] makes the snapshot of what the host says
at the start of each block, on the audio thread.

## Example

A 4/4 transport at 120 BPM and 48 kHz, where a beat is 24 000 frames. Start it on the next
bar, then read it.

```rust
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, PlayState, Transport};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
let max_block = Samples::new(512);
let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, max_block);
let mut machine = Machine::new(transport);

// The first frame that no node has rendered.
let now = Frame::new(1_000);
machine.command(Command::Play { at: At::NextBar }, now)?;

let start = machine.deadline().unwrap();
assert_eq!(start, Frame::new(96_000));
let playing = machine.advance(start).unwrap();

let position = playing.position_at(Frame::new(120_000));
assert_eq!(position.state, PlayState::Playing);
assert_eq!(position.beat, Beat::new(1.0));
assert_eq!(position.bar.beat_in_bar.get(), 2);

// The next sixteenth note.
let sixteenth = BeatDuration::new(0.25);
assert_eq!(
    playing.next_grid_frame(sixteenth, Frame::new(120_001)),
    Some(Frame::new(126_000)),
);
# Ok::<(), tutti_timeline::CommandError>(())
```

## Queued changes

[`Transport::next_change`] gives the next change of a snapshot, of any kind, with its frame, and
[`Transport::at`] the transport in force on a frame ([`Transport::spans`] over a whole block). The
nodes of a graph that compensates latency are on different frames: each reads the transport of its
own, and all of them change on the same one. A player can also get ready for a change before it
comes.

So an app needs two frames, both of which its graph gives:

- `Machine::command` takes the first frame that no node has rendered: the frames rendered, and
  the graph's output latency after them, and what is rendered before the snapshot is published. A
  change from there on is in time for every node.
- `Machine::advance` takes the frames rendered. It forgets the past and makes room in the queue.
  No reader hears when it is called.

A command that waits for a beat, a grid line or a bar line that playback does not reach has no frame, and is
in no snapshot until another change gives it one.

`Machine::command` gives each command a number, and [`Machine::finished`] says after each `advance`
which ones took effect, and on which frame. A stop cancels the plays given before it that still
wait.

## Runs

A player that reads by position does not ask for the position of every frame.
[`Transport::runs`] cuts a span into [`Run`]s, within each of which beats and seconds are
linear in frames: a run ends at a jump, at a point of the tempo map and, inside a tempo ramp,
every 64 frames counted from the [`Transport::roll_frame`]. A [`RunCursor`] also sees the jump
a new snapshot makes between two blocks.

## Time maps

A [`TimeMap`] says where in a source a player is: piecewise linear, from beats since an origin
(it follows the tempo) or from seconds of the tempo map (it does not) to seconds of source, with
jumps where two segments do not meet. Feed it the figures of a run.

## Locate, then roll

A seek, and a stop that moves the position, count up
[`Transport::locates`]. A [`Locate`] is the waiting: each player reports the count it is
prepared for, and it says to roll when all have or a bound has passed. It takes the frame it is
asked on and has no clock.

## Rules

- A time that has passed when a command is given is not dropped: the command takes effect on the
  first frame it can, and is counted.
- A `Machine` allocates, and belongs on the thread that publishes its snapshots. Reading a
  snapshot does not allocate.
- The position is continuous except at a seek or a loop wrap, and [`Jumps`] counts both.
- In a ramp a run's beat is within a frame of the tempo integral for any ramp between 60 and
  240 BPM lasting 0.1 s or more, at 16 kHz or higher.
- A loop may not be shorter than the largest block, so a block has at most one wrap. A lap
  keeps its fraction of a frame, so laps do not drift.
- A stopped transport counts its grid on the engine's clock from frame 0, which is what
  "start on the next bar" means before anything plays.
- `At::NextBar` follows the bar lines of the meter map in force; `At::NextGrid` a length in
  beats, which a change of signature does not change.
- A grid's lines are counted from the meter change in force, and each change is a line.
  `Transport::grid_position_of` reads the line in force at a beat and how far past it the beat
  is, and `Transport::grid_position_at` does so at a frame.
- A change of meter map (`Command::Meter`) does not move the position. Bars are numbered by the
  new map from beat 0, and a command queued for a bar or grid line takes the first line of the
  new map from the frame of the change.

## Later

Not in this crate yet:

- count-in;
- a command that changes the sample rate;
- external sync (MIDI clock, timecode, Link);
- varispeed and scrub.

## `no_std`

The crate is `no_std` with `alloc` and has no `unsafe` code. The `serde` feature, off by
default, reads and writes [`At`], [`LoopRegion`], [`TimeMap`] and its slopes, each through its own
check, and [`StopMode`].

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

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-timeline/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-timeline/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

[`Transport`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html
[`Machine`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Machine.html
[`TimeMap`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.TimeMap.html
[`HostTransport`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.HostTransport.html
[`Locate`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Locate.html
[`Transport::locates`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.locates
[`Run`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Run.html
[`RunCursor`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.RunCursor.html
[`Transport::runs`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.runs
[`Transport::roll_frame`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.roll_frame
[`At`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/enum.At.html
[`Jumps`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Jumps.html
[`LoopRegion`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.LoopRegion.html
[`Transport::next_change`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.next_change
[`Transport::at`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.at
[`Transport::spans`]: https://docs.rs/tutti-timeline/latest/tutti_timeline/struct.Transport.html#method.spans
