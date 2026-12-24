//! The lines of a grid, multiples of a length counted from the meter change in force, and the
//! bar lines past a given one.

use tutti_music::MeterMap;
use tutti_units::{Beat, BeatDuration};

/// Two beats this close are one line: far below a frame at any tempo a grid is used at.
pub(crate) const LINE_TOLERANCE: f64 = 1e-9;

/// Returns the first line after `beat` of the grid of `grid` under `meter`.
///
/// The lines are the beat of each meter change and every `grid` from it up to the next one, so
/// a grid as long as the bar of a signature is its bar lines. Before beat 0 the first change's
/// grid goes on backwards.
pub(crate) fn line_after(meter: &MeterMap, grid: BeatDuration, beat: Beat) -> Beat {
    let changes = meter.changes();
    let in_force = changes
        .partition_point(|c| c.beat <= beat)
        .saturating_sub(1);
    let origin = changes[in_force].beat;
    let mut index = libm::floor((beat - origin) / grid) + 1.0;
    if origin + grid * index <= beat {
        index += 1.0;
    }
    let line = origin + grid * index;
    match meter.change_after(beat) {
        Some(change) if line.get() >= change.get() - LINE_TOLERANCE => change,
        _ => line,
    }
}

/// Returns the bar line after `line`, which is one.
///
/// [`MeterMap::next_bar_line`] reads a beat just past a line as on it, so it is asked a notated
/// beat on, which is inside the bar `line` starts or on its end. A change of signature closer
/// than that is the next line.
pub(crate) fn bar_line_after(meter: &MeterMap, line: Beat) -> Beat {
    let next = meter.next_bar_line(line + meter.signature_at(line).beat_length());
    match meter.change_after(line) {
        Some(change) if change < next => change,
        _ => next,
    }
}

/// Returns the last line at or before `beat` of the grid [`line_after`] steps through, and its
/// index: the lines from the one on the first meter change, which is line 0, up to it.
///
/// The work is one pass over the meter changes before `beat`.
pub(crate) fn line_at_or_before(meter: &MeterMap, grid: BeatDuration, beat: Beat) -> (Beat, i64) {
    let changes = meter.changes();
    let beat = beat + BeatDuration::new(LINE_TOLERANCE);
    let in_force = changes
        .partition_point(|c| c.beat <= beat)
        .saturating_sub(1);
    let origin = changes[in_force].beat;
    // The lines of each span before this one: its change, and every `grid` short of the next.
    let before: i64 = changes[..=in_force]
        .windows(2)
        .map(|span| libm::ceil((span[1].beat - span[0].beat) / grid - LINE_TOLERANCE / grid.get()))
        .map(|lines| lines as i64)
        .sum();
    let steps = libm::floor((beat - origin) / grid);
    (origin + grid * steps, before.saturating_add(steps as i64))
}
