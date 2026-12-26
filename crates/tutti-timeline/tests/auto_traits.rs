//! Every public type is `Send + Sync`, so a snapshot crosses to the audio thread. A type
//! that stops being one fails to compile here.

use tutti_timeline::{
    At, Command, CommandError, CommandId, CommandOutcome, FinishedCommand, InvalidLoop, Jumped,
    Jumps, Locate, Locates, LoopRegion, LoopTooShort, Machine, NoSuchClip, NotFinite, PlayState,
    Playback, Position, Queued, Roll, Run, RunCursor, Runs, SecondsPerBeat, SecondsPerSecond,
    Segment, StopMode, TimeMap, TimeMapError, Transport,
};

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn every_public_type_is_send_and_sync() {
    assert_send_sync::<At>();
    assert_send_sync::<Command>();
    assert_send_sync::<CommandError>();
    assert_send_sync::<CommandId>();
    assert_send_sync::<CommandOutcome>();
    assert_send_sync::<FinishedCommand>();
    assert_send_sync::<Machine>();
    assert_send_sync::<Queued<'static>>();
    assert_send_sync::<StopMode>();
    assert_send_sync::<InvalidLoop>();
    assert_send_sync::<Jumped>();
    assert_send_sync::<Jumps>();
    assert_send_sync::<LoopRegion>();
    assert_send_sync::<LoopTooShort>();
    assert_send_sync::<NotFinite>();
    assert_send_sync::<PlayState>();
    assert_send_sync::<Playback>();
    assert_send_sync::<Position>();
    assert_send_sync::<Run>();
    assert_send_sync::<RunCursor>();
    assert_send_sync::<Runs<'static>>();
    assert_send_sync::<Transport>();
    assert_send_sync::<SecondsPerBeat>();
    assert_send_sync::<SecondsPerSecond>();
    assert_send_sync::<Segment<tutti_units::Beat>>();
    assert_send_sync::<TimeMap<tutti_units::Seconds>>();
    assert_send_sync::<TimeMapError>();
    assert_send_sync::<Locate>();
    assert_send_sync::<Locates>();
    assert_send_sync::<NoSuchClip>();
    assert_send_sync::<Roll>();
}
