//! Play, stop, seek, loop and change the tempo of a song at exact moments.
//!
//! These are the buttons of a media player, for programs that make sound. This crate keeps
//! track of where the song is, and applies each change on the exact frame you ask for. A
//! *frame* is one time step of audio: 48 000 of them make a second at 48 kHz.
//!
//! You can ask for a change on a certain frame, on a beat, on the next bar or right away. The
//! crate makes no sound and has no clock: your program says how many frames it has rendered.
//!
//! # Quick start
//!
//! Start playing on the next bar. At 120 BPM (beats per minute) a beat is 24 000 frames, and a
//! bar of 4/4 is four beats:
//!
//! ```
//! use tutti_timeline::tutti_music::MeterMap;
//! use tutti_timeline::tutti_tempo::TempoMap;
//! use tutti_timeline::tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
//! use tutti_timeline::{At, Command, Machine, PlayState, Transport};
//!
//! let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
//! let meter = MeterMap::default(); // 4/4
//! let largest_block = Samples::new(512);
//! let transport = Transport::new(tempo, meter, SampleRate::HZ_48000, largest_block);
//! let mut machine = Machine::new(transport);
//!
//! // 1 000 frames have been rendered. Press play, on the next bar.
//! machine.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
//! let start = machine.deadline().unwrap();
//! assert_eq!(start, Frame::new(96_000));
//!
//! // Later, the audio reaches that frame.
//! let playing = machine.advance(start).unwrap();
//! let position = playing.position_at(Frame::new(120_000));
//! assert_eq!(position.state, PlayState::Playing);
//! assert_eq!(position.beat, Beat::new(1.0));
//! # Ok::<(), tutti_timeline::CommandError>(())
//! ```
//!
//! A [`Machine`] takes your commands. A [`Transport`] is a snapshot of the playback state that
//! you read, and the machine makes a new one for every change.
//!
//! # Reading ahead of a change
//!
//! A new snapshot already lists the changes to come. Ask it for the transport in force on a
//! frame with [`Transport::at`], then read that:
//!
//! ```
//! # use tutti_timeline::tutti_music::MeterMap;
//! # use tutti_timeline::tutti_tempo::TempoMap;
//! # use tutti_timeline::tutti_units::{Bpm, Frame, SampleRate, Samples};
//! # use tutti_timeline::{At, Command, Machine, PlayState, Transport};
//! # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
//! # let transport =
//! #     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
//! # let mut machine = Machine::new(transport);
//! let queued = machine.command(Command::Play { at: At::NextBar }, Frame::new(1_000))?;
//! let transport = queued.transport.unwrap();
//!
//! let frame = Frame::new(96_000);
//! assert_eq!(transport.position_at(frame).state, PlayState::Stopped);
//! assert_eq!(transport.at(frame).position_at(frame).state, PlayState::Playing);
//! # Ok::<(), tutti_timeline::CommandError>(())
//! ```
//!
//! # Loop two bars
//!
//! Two bars of 4/4 are beats 0 to 8, or 192 000 frames at this tempo:
//!
//! ```
//! # use tutti_timeline::tutti_music::MeterMap;
//! # use tutti_timeline::tutti_tempo::TempoMap;
//! # use tutti_timeline::tutti_units::{Bpm, SampleRate, Samples};
//! # use tutti_timeline::{At, Command, Machine, Transport};
//! use tutti_timeline::LoopRegion;
//! use tutti_timeline::tutti_units::{Beat, Frame};
//!
//! # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
//! # let transport =
//! #     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
//! # let mut machine = Machine::new(transport);
//! let region = LoopRegion::new(Beat::new(0.0), Beat::new(8.0)).unwrap();
//! let start = Frame::ZERO;
//! machine.command(Command::Loop { region: Some(region), at: At::NextBlock }, start)?;
//! machine.command(Command::Play { at: At::NextBlock }, start)?;
//! let looping = machine.advance(start).unwrap();
//!
//! // One frame past the second bar, the song is back at the start.
//! assert!(looping.position_at(Frame::new(192_001)).beat < Beat::new(0.001));
//! # Ok::<(), tutti_timeline::CommandError>(())
//! ```
//!
//! # Change the tempo
//!
//! The position does not jump when the tempo changes. Only its speed does:
//!
//! ```
//! # use tutti_timeline::tutti_music::MeterMap;
//! # use tutti_timeline::tutti_tempo::TempoMap;
//! # use tutti_timeline::tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};
//! # use tutti_timeline::{At, Command, Machine, Transport};
//! # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
//! # let transport =
//! #     Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512));
//! # let mut machine = Machine::new(transport);
//! machine.command(Command::Play { at: At::NextBlock }, Frame::ZERO)?;
//! // Half as fast, from the next bar after frame 1 000.
//! let map = TempoMap::constant(Bpm::new(60.0).unwrap());
//! machine.command(Command::Tempo { map, at: At::NextBar }, Frame::new(1_000))?;
//! let slower = machine.advance(Frame::new(96_000)).unwrap();
//!
//! // The bar line is still beat 4, and a beat now lasts 48 000 frames.
//! assert_eq!(slower.position_at(Frame::new(96_000)).beat, Beat::new(4.0));
//! assert_eq!(slower.position_at(Frame::new(144_000)).beat, Beat::new(5.0));
//! # Ok::<(), tutti_timeline::CommandError>(())
//! ```
//!
//! # A range of beats
//!
//! To record or export from one beat to another, or to keep each lap of a loop as a take, give
//! a [`BeatRangeTracker`] each span of frames that was played. It says where the song came into
//! the range and where it left, through loops, seeks, stops and changes of tempo.
//!
//! # What is heard now
//!
//! A sound card plays a block some time after it is rendered, so what is heard can be from
//! before the last change. A machine given a
//! [history length](Machine::set_history_length) answers for such frames with
//! [`Machine::position_at`].
//!
//! # Which type do you need?
//!
//! **To control playback**, give [`Command`]s to a [`Machine`]. Each command says when with an
//! [`At`]: a frame, a beat, the next bar, the next grid line or right away. A stop says where
//! the position goes with [`StopMode`], and a loop is a [`LoopRegion`].
//!
//! **To find where the song is**, ask a [`Transport`] for a [`Position`]: beat, tempo, bar,
//! whether it plays, and how often it has jumped. It can also give the frame of the next
//! sixteenth note or bar line.
//!
//! **To play audio that follows the position**, cut a block into [`Run`]s with
//! [`Transport::runs`], or with a [`RunCursor`] across blocks. Within a run the position moves
//! evenly.
//!
//! **To play a recording in time with the song**, use a [`TimeMap`]. It says where in the
//! recording to be at each beat or second.
//!
//! **Inside a plugin**, where the host decides, use a [`HostTransport`] in place of a
//! [`Machine`].
//!
//! **To get players ready before starting**, after a seek, use a [`Locate`].
//!
//! **To follow a range of beats**, use a [`BeatRangeTracker`].
//!
//! # Threads and time
//!
//! A [`Machine`] allocates when it makes a snapshot, so keep it off the audio thread. Reading a
//! [`Transport`] does not allocate. Code with a delay reads ahead of the rest, so a command is
//! given [two frame numbers](Machine#the-two-frames).
//!
//! The tempo and meter maps come from [`tutti_tempo`] and [`tutti_music`], and the units such as
//! [`Frame`](tutti_units::Frame) from [`tutti_units`]. All three are re-exported. So is
//! [`bytemuck`], whose `Pod` (plain old data) [`HostSnapshot`] implements.
//!
//! # Crate features
//!
//! - `serde` (off by default): `Serialize` and `Deserialize` for [`At`], [`LoopRegion`],
//!   [`TimeMap`] and its speeds, [`StopMode`], and [`Position`] with its parts. Reading checks
//!   each value that has a rule.
//!
//! The crate is `no_std` with `alloc` and has no `unsafe` code.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

mod at;
mod beat_range;
mod command;
mod grid;
mod host;
mod locate;
mod loop_region;
mod machine;
mod runs;
mod time_map;
mod transport;

/// Its `Pod` and `Zeroable` are what [`HostSnapshot`] implements.
pub use bytemuck;
pub use tutti_music;
pub use tutti_tempo;
pub use tutti_units;

pub use at::At;
pub use beat_range::{BeatRangeTracker, Pass, PassEnd, Passes};
pub use command::{Command, CommandError, CommandId, CommandResult, FinishedCommand, StopMode};
pub use host::{HostPosition, HostSnapshot, HostTransport};
pub use locate::{Locate, NoSuchClip, Roll};
pub use loop_region::{InvalidLoop, LoopRegion, LoopTooShort};
pub use machine::{Cancelled, CommandStep, Machine, Queued, WaitingCommand};
pub use runs::{Run, RunCursor, Runs};
pub use time_map::{SecondsPerBeat, SecondsPerSecond, Segment, TimeAxis, TimeMap, TimeMapError};
pub use transport::{
    GridPosition, Jumped, Jumps, LocateId, NotFinite, PlayState, Playback, Position, Revision,
    Transport,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
