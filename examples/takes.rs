//! Records a loop of one bar as takes: each lap is one.
//!
//! The program renders in blocks, as an audio callback does, and asks a tracker which frames of
//! each block are inside the bar.
//!
//! ```sh
//! cargo run --example takes
//! ```

use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, BeatRangeTracker, Command, Machine, Pass, StopMode, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const BLOCK: Samples = Samples::new(512);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("not a tempo")?);
    let transport = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, BLOCK);
    let mut machine = Machine::new(transport);

    let bar = Beat::ZERO..Beat::new(4.0);
    let region = (bar.start, bar.end).try_into()?;
    let at = At::NextBlock;
    let region = Some(region);
    let _ = machine.command(Command::Loop { region, at }, Frame::ZERO)?;
    let _ = machine.command(Command::Play { at }, Frame::ZERO)?;
    // Stop a little into the third lap.
    let mode = StopMode::Stop;
    let at = At::Frame(Frame::new(200_000));
    let _ = machine.command(Command::Stop { at, mode }, Frame::ZERO)?;

    let mut tracker = BeatRangeTracker::new(bar).ok_or("not a range")?;
    let mut begun = None;
    let mut takes = Vec::new();
    let mut frame = Frame::ZERO;
    while frame < Frame::new(220_000) {
        let end = frame + BLOCK;
        machine.advance(frame);
        for pass in tracker.follow(machine.transport(), frame..end) {
            match pass {
                Pass::Began { frame } => begun = Some(frame),
                Pass::Ended { frame, end } => {
                    if let Some(first) = begun.take() {
                        takes.push(first..frame);
                        let length = frame.get() - first.get();
                        println!("take {}: {length} frames, {end:?}", takes.len());
                    }
                }
            }
        }
        frame = end;
    }
    assert_eq!(takes.len(), 3);
    Ok(())
}
