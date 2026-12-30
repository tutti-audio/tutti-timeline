//! The revisions of transports that are built are none that a machine or a host gives. A test
//! program of its own, so that few transports are built in it before the ones compared.

use std::collections::HashSet;
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

#[test]
fn a_built_transport_has_no_number_of_a_machine() {
    let build = || {
        let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
        let meter = MeterMap::default();
        Transport::new(tempo, meter, SampleRate::HZ_48000, Samples::new(64))
    };
    let built: HashSet<_> = (0..8).map(|_| build().revision()).collect();
    let mut machine = Machine::new(build());
    for edit in 0..32_u32 {
        assert!(!built.contains(&machine.transport().revision()), "{edit}");
        let seek = Command::Seek {
            to: Beat::new(f64::from(edit)),
            at: At::NextBlock,
        };
        machine.command(seek, Frame::new(edit.into())).unwrap();
        machine.advance(Frame::new(edit.into()));
    }
}
