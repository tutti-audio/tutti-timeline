//! The memory of a history follows what was changed within its length, not all that ever was.
//!
//! A test binary of its own: it counts every byte, so nothing else may run beside its test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

/// The system's allocator, counting the bytes that are in use.
struct Counting;

static IN_USE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to `System` as it came, which keeps the contract.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        IN_USE.fetch_add(layout.size(), Relaxed);
        // SAFETY: the caller's promise about `layout` is passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` came from `System` with this `layout`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_history_drops_what_is_older_than_its_length() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let rate = SampleRate::HZ_48000;
    let transport = Transport::new(tempo, MeterMap::default(), rate, Samples::new(64));
    let mut machine = Machine::new(transport);
    // 100 changes fit in it.
    machine.set_history_length(Samples::new(6_400));

    let mut block = 0_u64;
    let mut change = |machine: &mut Machine, count: u64| {
        for _ in 0..count {
            let now = Frame::new(block * 64);
            let seek = Command::Seek {
                to: Beat::new(block as f64),
                at: At::NextBlock,
            };
            let _ = machine.command(seek, now).unwrap();
            machine.advance(now);
            block += 1;
        }
    };

    change(&mut machine, 1_000);
    let early = IN_USE.load(Relaxed);
    change(&mut machine, 10_000);
    let late = IN_USE.load(Relaxed);
    // Keeping all of them would take megabytes.
    assert!(late < early + 10_000, "{early} then {late} bytes in use");
}
