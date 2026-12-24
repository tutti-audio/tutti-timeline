//! No query allocates: a block's thread asks them.

use crate::common::*;
use assert_no_alloc::assert_no_alloc;
use tutti_timeline::{
    At, Command, Locate, Machine, RunCursor, Segment, StopMode, TimeMap, Transport,
};
use tutti_units::{Beat, Seconds};

#[test]
fn no_query_allocates() {
    let changing = meter(&[(0.0, 4, 4), (8.0, 7, 8)]);
    let looped = playing(Transport::new(ramp(), changing, RATE, BLOCK), 100, 0.0)
        .with_loop(Some(region(2.0, 10.0)))
        .unwrap();
    let still = stopped(ramp());
    let mut machine = Machine::new(looped.clone());
    for at in [
        At::Beat(beat(9.0)),
        At::NextGrid(length(4.0)),
        At::NextBar,
        At::NextBlock,
    ] {
        machine
            .command(Command::Play { at: At::NextBlock }, frame(100))
            .unwrap();
        machine
            .command(Command::Seek { to: beat(1.0), at }, frame(100))
            .unwrap();
    }
    let segments = (0..100).map(|k| Segment {
        start: length(f64::from(k)),
        source: Seconds::new(f64::from(k % 3)),
        slope: tutti_timeline::SecondsPerBeat::new(0.5).unwrap(),
    });
    let map = TimeMap::<Beat>::new(segments).unwrap();
    let mut hint = 0;
    let mut acc = 0;
    let mut driven = Machine::new(looped.clone());
    let mut locate = Locate::new(driven.transport().locates(), beat(0.0), 4, frame(0), None);
    let mut cursor = RunCursor::default();
    let mut metered = Machine::new(looped.clone());
    let remeter = Command::Meter {
        map: meter(&[(0.0, 3, 4)]),
        at: At::NextGrid(length(4.0)),
    };
    assert_no_alloc(|| {
        acc += u64::from(metered.command(remeter, frame(100)).unwrap().is_some());
        let stop = Command::Stop {
            at: At::NextGrid(length(3.0)),
            mode: StopMode::Pause,
        };
        acc += u64::from(metered.command(stop, frame(100)).unwrap().is_some());
        acc += metered.deadline().map_or(0, |f| f.get());
        for transport in [&looped, &still] {
            for step in 0..4_000 {
                let at = frame(step * 977);
                let to = frame(step * 977 + 500_000);
                let position = transport.position_at(at);
                acc += position.jumps.get() + position.bar.bar.get() as u64;
                let target = beat(step as f64 * 0.01);
                acc += transport.next_frame_at(target, at).map_or(0, |f| f.get());
                acc += transport
                    .next_grid_frame(length(0.25), at)
                    .map_or(0, |f| f.get());
                acc += transport.next_bar_frame(at).map_or(0, |f| f.get());
                acc += transport
                    .grid_position_at(length(0.25), at)
                    .map_or(0, |p| p.index.unsigned_abs());
                acc += transport
                    .grid_position_of(length(0.25), target)
                    .map_or(0, |p| p.index.unsigned_abs());
                acc += transport.jumps_between(at, to).total();
                acc += transport
                    .frames_per_beat_at(at)
                    .map_or(0, |f| f.get() as u64);
                acc += transport.playback().eq(&looped.playback()) as u64;
                let block = at..frame(step * 977 + 512);
                for run in transport
                    .runs(block.clone())
                    .chain(cursor.runs(transport, block))
                {
                    acc += run.beat_at(at).get().abs() as u64 + u64::from(run.jumped());
                    let x = run.beat_at(at) - beat(0.0);
                    let index = map.segment_at(x, &mut hint);
                    let source = map.segments()[index].source_at(x) + map.source_at(x);
                    acc += source.get().abs() as u64 + u64::from(map.jumps_at(index));
                }
                acc += machine.deadline().map_or(0, |f| f.get());
            }
        }
    });
    assert_no_alloc(|| {
        for block in 1..2_000 {
            let now = frame(block * 64);
            let at = At::Frame(frame(block * 64 + 32));
            let commands = [
                Command::Stop {
                    at,
                    mode: StopMode::Pause,
                },
                Command::Seek { to: beat(1.0), at },
                Command::Play { at },
            ];
            for command in commands {
                acc += u64::from(driven.command(command, now).unwrap().is_some());
            }
            acc += u64::from(driven.advance(frame(block * 64 + 32)).is_some());
            let count = driven.transport().locates();
            locate.report((block % 4) as usize, Some(count)).unwrap();
            acc += u64::from(locate.poll(now).is_some());
        }
    });
    assert!(acc > 0, "the calls ran");
}
