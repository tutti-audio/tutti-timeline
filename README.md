# tutti-timeline

[![CI](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-timeline/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-timeline/blob/main/Cargo.toml)

Play, stop, seek, loop and change the tempo of a song at exact moments. These are the buttons of
a media player, for Rust programs that make sound.

- Start, stop or jump on a chosen instant: a beat, the next bar, or right away.
- Loop a part of the song, and change the tempo while it plays.
- Ask where the song is, down to a single sample: beat, bar and tempo.
- Ask where it was, for what a sound card is only now playing.
- Follow a range of beats through loops and seeks, to record it or export it.
- Inside a plugin, follow the host program's transport.
- Reading the position never allocates.

## Example

The crate is not on crates.io yet, so depend on it from git:

```toml
[dependencies]
tutti-timeline = { git = "https://github.com/tutti-audio/tutti-timeline" }
```

Start playing on the next bar. A *frame* is one time step of audio, and at 120 BPM and 48 kHz a
beat is 24 000 of them:

```rust
use tutti_timeline::tutti_music::MeterMap;
use tutti_timeline::tutti_tempo::TempoMap;
use tutti_timeline::tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
use tutti_timeline::{At, Command, Machine, PlayState, Transport};

fn main() -> Result<(), tutti_timeline::CommandError> {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let meter = MeterMap::default(); // 4/4
    let largest_block = Samples::new(512);
    let transport = Transport::new(tempo, meter, SampleRate::HZ_48000, largest_block);
    let mut machine = Machine::new(transport);

    // 1 000 frames have been rendered. Press play, on the next bar.
    machine.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
    let start = machine.deadline().unwrap();
    assert_eq!(start, Frame::new(96_000));

    // Later, the audio reaches that frame.
    let playing = machine.advance(start).unwrap();
    let position = playing.position_at(Frame::new(120_000));
    assert_eq!(position.state, PlayState::Playing);
    assert_eq!(position.beat, Beat::new(1.0));
    Ok(())
}
```

## More

- The [documentation of the crate](https://github.com/tutti-audio/tutti-timeline/blob/main/src/lib.rs)
  shows how to loop two bars and change the tempo. Build it with `cargo doc --open`.
- Not here yet: count-in, changing the sample rate, following an external clock (MIDI clock,
  timecode, Link), and playing at varying speed or scrubbing.
- The crate is `no_std` with `alloc`. The optional `serde` feature saves and loads its values.
- Needs Rust 1.100 or newer.
- To work on the crate itself, see
  [CONTRIBUTING.md](https://github.com/tutti-audio/tutti-timeline/blob/main/CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-timeline/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/tutti-audio/tutti-timeline/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
