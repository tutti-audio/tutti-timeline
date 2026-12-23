//! What is read back is checked as what is built.

use ::serde::Deserialize;
use ::serde::de::value::{Error, MapAccessDeserializer, MapDeserializer};
use tutti_transport::At;
use tutti_units::{Beat, BeatDuration, Frame};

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
