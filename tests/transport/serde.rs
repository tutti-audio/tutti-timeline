//! What is read back is checked as what is built.

use ::serde::Deserialize;
use ::serde::de::value::{Error, MapAccessDeserializer, MapDeserializer};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Playback, Position, SecondsPerBeat, SecondsPerSecond, Segment, StopMode, TimeMap, Transport,
};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples, Seconds};

/// Reads `At`'s variant `name` holding `figure`, past what JSON can write (NaN, infinity).
fn read(name: &'static str, figure: f64) -> Result<At, Error> {
    let entries = MapDeserializer::new(std::iter::once((name, figure)));
    At::deserialize(MapAccessDeserializer::new(entries))
}

#[test]
fn an_at_reads_back_as_it_was_written() {
    for at in [
        At::Frame(Frame::new(48_000)),
        At::Beat(Beat::new(-2.5)),
        At::NextGrid(BeatDuration::new(0.25)),
        At::NextBar,
        At::NextBlock,
    ] {
        let text = serde_json::to_string(&at).unwrap();
        assert_eq!(serde_json::from_str::<At>(&text).unwrap(), at);
    }
}

#[test]
fn a_time_that_is_none_is_refused() {
    assert_eq!(read("Beat", 1.5).unwrap(), At::Beat(Beat::new(1.5)));
    for figure in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(read("Beat", figure).is_err(), "Beat({figure}) was read");
        assert!(
            read("NextGrid", figure).is_err(),
            "NextGrid({figure}) was read"
        );
    }
    for figure in [0.0, -1.0] {
        assert!(
            read("NextGrid", figure).is_err(),
            "NextGrid({figure}) was read"
        );
    }
}

#[test]
fn a_time_map_reads_back_as_it_was_written() {
    let map = TimeMap::<Beat>::new([segment(0.0, -1.0, 0.5), segment(4.0, 2.0, 0.25)]).unwrap();
    let text = serde_json::to_string(&map).unwrap();
    assert_eq!(serde_json::from_str::<TimeMap<Beat>>(&text).unwrap(), map);
    let seconds = TimeMap::<Seconds>::from_markers(
        [(Seconds::new(0.0), Seconds::new(1.0))],
        SecondsPerSecond::new(1.5).unwrap(),
    )
    .unwrap();
    let text = serde_json::to_string(&seconds).unwrap();
    assert_eq!(
        serde_json::from_str::<TimeMap<Seconds>>(&text).unwrap(),
        seconds
    );
}

#[test]
fn what_is_no_time_map_is_not_read() {
    let read = |text: &str| serde_json::from_str::<TimeMap<Beat>>(text);
    let one =
        |start: f64, slope: f64| format!(r#"{{"start":{start},"source":0.0,"slope":{slope}}}"#);
    assert!(read(&format!("[{}]", one(0.0, 0.5))).is_ok());
    let refused = |text: String, why: &str| {
        let error = read(&text).expect_err("read").to_string();
        assert!(error.contains(why), "{error}");
    };
    refused("[]".into(), "needs a segment");
    refused(
        format!("[{},{}]", one(1.0, 0.5), one(1.0, 0.5)),
        "does not start after",
    );
    refused(format!("[{}]", one(0.0, 0.0)), "0.0");
    let many: Vec<String> = (0..4097).map(|k| one(f64::from(k), 0.5)).collect();
    refused(format!("[{}]", many.join(",")), "no more than 4096");
}

fn segment(start: f64, source: f64, slope: f64) -> Segment<Beat> {
    Segment {
        start: BeatDuration::new(start),
        source: Seconds::new(source),
        slope: SecondsPerBeat::new(slope).unwrap(),
    }
}

#[test]
fn each_stop_mode_reads_and_writes_as_its_name() {
    for (mode, text) in [
        (StopMode::Stop, r#""Stop""#),
        (StopMode::Pause, r#""Pause""#),
        (StopMode::ReturnToStart, r#""ReturnToStart""#),
    ] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), text);
        assert_eq!(serde_json::from_str::<StopMode>(text).unwrap(), mode);
    }
    assert!(serde_json::from_str::<StopMode>(r#""Rewind""#).is_err());
}

#[test]
fn a_position_reads_back_as_it_was_written() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let transport = Transport::new(
        tempo,
        MeterMap::default(),
        SampleRate::HZ_48000,
        Samples::new(64),
    );
    let playing = Playback::Playing {
        since: Frame::ZERO,
        from: Beat::new(3.5),
    };
    let transport = transport.with_playback(playing).unwrap();
    let position = transport.position_at(Frame::new(60_000));
    let text = serde_json::to_string(&position).unwrap();
    assert_eq!(
        serde_json::from_str::<Position>(&text).unwrap(),
        position,
        "{text}"
    );
}
