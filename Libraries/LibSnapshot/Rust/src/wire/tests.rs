/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;

use super::{Field, Wire, difference};
use crate::Refusal;
use crate::stream::{ByteReader, ByteWriter};

fn fields<const N: usize>(fields: [(&str, Wire); N]) -> Vec<Field> {
    fields.map(|(name, wire)| Field::new(name, wire)).into()
}

/// A list of the videos of a page, with one of everything that a type can be.
fn videos() -> Wire {
    Wire::list(Wire::Record(fields([
        ("title", Wire::optional(Wire::Text)),
        ("muted", Wire::Boolean),
        ("volume", Wire::Double),
        ("offset", Wire::Signed),
        ("poster", Wire::Bytes),
        (
            "state",
            Wire::Choice(fields([
                ("paused", Wire::NOTHING),
                (
                    "playing",
                    Wire::Record(fields([("rate", Wire::Double), ("since", Wire::Unsigned)])),
                ),
            ])),
        ),
    ])))
}

fn two_videos() -> Vec<u8> {
    let mut output = ByteWriter::default();
    output.unsigned(2);

    output.boolean(true);
    output.text(Utf16String::from_utf8("a cat").as_units());
    output.boolean(false);
    output.double(0.5);
    output.signed(-3);
    output.length_and_bytes(&[1, 2, 3]);
    output.unsigned(1);
    output.double(1.25);
    output.unsigned(70_000);

    output.boolean(false);
    output.boolean(true);
    output.double(1.0);
    output.signed(0);
    output.length_and_bytes(&[]);
    output.unsigned(0);
    output.bytes
}

fn description(wire: &Wire) -> Vec<u8> {
    let mut output = ByteWriter::default();
    wire.write(&mut output);
    output.bytes
}

#[test]
fn a_type_comes_back_and_reads_as_text() {
    let bytes = description(&videos());
    let mut input = ByteReader::new(&bytes);
    assert_eq!((Wire::read(&mut input), input.is_at_end()), (Ok(videos()), true));
    assert_eq!(
        videos().to_string(),
        "list of (title: optional text, muted: boolean, volume: double, offset: signed, poster: bytes, \
         state: one of (paused | playing: (rate: double, since: unsigned)))"
    );
}

#[test]
fn a_type_says_where_its_values_end() {
    let bytes = two_videos();
    let mut input = ByteReader::new(&bytes);
    assert_eq!((videos().skip(&mut input), input.is_at_end()), (Ok(()), true));
    for length in 0..bytes.len() {
        assert!(
            videos().skip(&mut ByteReader::new(&bytes[..length])).is_err(),
            "{length}"
        );
    }
    let bytes = [&bytes[..bytes.len() - 1], &[2]].concat();
    assert_eq!(
        videos().skip(&mut ByteReader::new(&bytes)),
        Err(Refusal::damaged("a choice is out of bounds"))
    );
}

#[test]
fn no_damaged_description_does_harm() {
    let bytes = description(&videos());
    for length in 0..bytes.len() {
        assert!(Wire::read(&mut ByteReader::new(&bytes[..length])).is_err(), "{length}");
    }
    for position in 0..bytes.len() {
        for byte in 0..=u8::MAX {
            let mut bytes = bytes.clone();
            bytes[position] = byte;
            if let Ok(wire) = Wire::read(&mut ByteReader::new(&bytes)) {
                assert_eq!(
                    wire.to_string(),
                    Wire::read(&mut ByteReader::new(&description(&wire)))
                        .unwrap()
                        .to_string()
                );
            }
        }
    }
    let lists = vec![description(&Wire::list(Wire::Text))[0]; 1 << 20];
    assert_eq!(
        Wire::read(&mut ByteReader::new(&lists)),
        Err(Refusal::damaged("a type nests too deeply"))
    );
}

#[test]
fn no_value_takes_fewer_bytes_than_its_type_says() {
    let Wire::List(of) = videos() else { unreachable!() };
    let fewest = of.fewest_bytes();
    let bytes = vec![0; fewest];
    let mut input = ByteReader::new(&bytes);
    assert_eq!((of.skip(&mut input), input.is_at_end()), (Ok(()), true));
    assert!(of.skip(&mut ByteReader::new(&bytes[1..])).is_err());
}

#[test]
fn a_list_of_nothing_could_be_of_any_length() {
    let nothing = [Wire::NOTHING, Wire::Record(fields([("nothing", Wire::NOTHING)]))];
    for nothing in nothing {
        let bytes = description(&Wire::List(Box::new(nothing)));
        assert_eq!(
            Wire::read(&mut ByteReader::new(&bytes)),
            Err(Refusal::damaged("nothing limits the length of a list"))
        );
    }
}

#[test]
fn a_type_knows_whether_it_is_too_deep_to_read() {
    let layers: [fn(Wire) -> Wire; 4] = [
        Wire::optional,
        Wire::list,
        |wire| Wire::Record(fields([("first", Wire::Text), ("second", wire)])),
        |wire| Wire::Choice(fields([("first", wire), ("second", Wire::NOTHING)])),
    ];
    for depth in 0..40 {
        let wire = (0..depth).fold(Wire::Boolean, |wire, index| layers[index % layers.len()](wire));
        let mut bytes = ByteWriter::default();
        wire.write(&mut bytes);
        let is_read = Wire::read(&mut ByteReader::new(&bytes.bytes)).is_ok();
        assert_eq!(wire.is_too_deep_to_read(), !is_read, "{depth}");
        assert_eq!(is_read, depth <= 16);
    }
}

#[test]
fn the_first_difference_is_named() {
    let changed = |change: fn(&mut Vec<Field>)| {
        let Wire::List(mut of) = videos() else { unreachable!() };
        let Wire::Record(fields) = &mut *of else { unreachable!() };
        change(fields);
        difference("page", &Wire::List(of), &videos()).map(|refusal| refusal.to_string())
    };
    assert_eq!(changed(|_| {}), None);
    for (change, expected) in [
        (
            (|fields| fields[2].wire = Wire::Unsigned) as fn(&mut Vec<Field>),
            "unsigned became double (at page, volume)",
        ),
        (
            |fields| fields[2].name = "gain".into(),
            "\"gain\" became \"volume\" (at page)",
        ),
        (|fields| fields.swap(1, 2), "\"volume\" became \"muted\" (at page)"),
        (|fields| fields.truncate(5), "5 fields became 6 (at page)"),
        (
            |fields| fields[0].wire = Wire::optional(Wire::Bytes),
            "bytes became text (at page, title)",
        ),
        (
            |fields| fields[5].wire = Wire::Choice(vec![Field::new("playing", Wire::NOTHING)]),
            "\"playing\" became \"paused\" (at page, state)",
        ),
        (
            |fields| {
                let Wire::Choice(choices) = &fields[5].wire else {
                    unreachable!()
                };
                fields[5].wire = Wire::Record(choices.clone());
            },
            "(paused: (), playing: (rate: double, since: unsigned)) became \
             one of (paused | playing: (rate: double, since: unsigned)) (at page, state)",
        ),
    ] {
        assert_eq!(changed(change).as_deref(), Some(expected));
    }
}
