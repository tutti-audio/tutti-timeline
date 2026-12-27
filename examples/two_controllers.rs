//! A keyboard and a foot switch give commands to one machine.
//!
//! The foot switch's commands wait for the next bar. When the keyboard asks for something at
//! once, what the foot switch has waiting that would undo it is taken back first.
//!
//! ```sh
//! cargo run --example two_controllers
//! ```

use std::collections::BTreeSet;
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, CommandError, CommandId, Machine, StopMode, Transport};
use tutti_units::{Bpm, Frame, SampleRate, Samples};

/// Queues the keyboard's `command`, after taking back what would undo it.
fn give(
    machine: &mut Machine,
    foot_switch: &mut BTreeSet<CommandId>,
    command: Command,
    from: Frame,
) -> Result<(), CommandError> {
    if machine.applies_at(&command, from)? == Some(from) {
        let cancelled = machine.cancel_if(from, |id, waiting| {
            foot_switch.contains(&id) && command.is_undone_by(waiting)
        });
        for waiting in cancelled.commands {
            println!("taken back: {:?}", waiting.command);
            foot_switch.remove(&waiting.id);
        }
    }
    let _ = machine.command(command, from)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tempo = TempoMap::constant(Bpm::new(120.0).ok_or("not a tempo")?);
    let transport = Transport::new(
        tempo,
        MeterMap::default(),
        SampleRate::HZ_48000,
        Samples::new(512),
    );
    let mut machine = Machine::new(transport);
    let mut foot_switch = BTreeSet::new();

    let at = At::NextBlock;
    let _ = machine.command(Command::Play { at }, Frame::ZERO)?;
    machine.advance(Frame::ZERO);
    let mode = StopMode::Stop;
    let stop = Command::Stop {
        at: At::NextBar,
        mode,
    };
    foot_switch.insert(machine.command(stop, Frame::new(1_000))?.id);

    // The player presses play before the bar is over, and means to go on playing.
    let play = Command::Play { at };
    give(&mut machine, &mut foot_switch, play, Frame::new(2_000))?;

    assert_eq!(machine.pending(), 1);
    assert!(foot_switch.is_empty());
    Ok(())
}
