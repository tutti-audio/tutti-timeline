//! Shows where the song is heard, behind what has been rendered.
//!
//! The sound card here plays each frame half a second after it is rendered, so what it plays can
//! be from before a stop that has already been applied.
//!
//! ```sh
//! cargo run --example playhead
//! ```

use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, StopMode, Transport};
use tutti_units::{Bpm, Frame, SampleRate, Samples};

const DELAY: u64 = 24_000;
const BLOCK: Samples = Samples::new(12_000);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("not a tempo")?);
    let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, BLOCK);
    let mut machine = Machine::new(transport);
    machine.set_history_length(Samples::new(48_000));

    let at = At::NextBlock;
    let _ = machine.command(Command::Play { at }, Frame::ZERO)?;
    let mode = StopMode::Stop;
    let at = At::Frame(Frame::new(60_000));
    let _ = machine.command(Command::Stop { at, mode }, Frame::ZERO)?;

    for block in 0..10 {
        let rendered = Frame::new(block * BLOCK.get() as u64);
        machine.advance(rendered);
        let Some(heard) = rendered.get().checked_sub(DELAY) else {
            continue;
        };
        let position = machine
            .position_at(Frame::new(heard))
            .ok_or("older than the history")?;
        println!(
            "rendered {:>6}, heard {heard:>6}: beat {:.2}, {:?}",
            rendered.get(),
            position.beat.get(),
            position.state,
        );
    }
    Ok(())
}
