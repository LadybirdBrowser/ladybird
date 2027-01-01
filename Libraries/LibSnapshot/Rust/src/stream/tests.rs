/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;

use super::{ByteReader, ByteWriter};

fn written(write: impl FnOnce(&mut ByteWriter)) -> Vec<u8> {
    let mut output = ByteWriter::default();
    write(&mut output);
    output.bytes
}

#[test]
fn numbers_come_back() {
    for (value, length) in [(0, 1), (127, 1), (128, 2), (u64::from(u32::MAX), 5), (u64::MAX, 10)] {
        let bytes = written(|output| output.unsigned(value));
        let mut input = ByteReader::new(&bytes);
        assert_eq!((input.unsigned(), input.is_at_end()), (Ok(value), true));
        assert_eq!(bytes.len(), length, "{value}");
    }
    for (value, length) in [
        (0, 1),
        (-1, 1),
        (63, 1),
        (-64, 1),
        (64, 2),
        (i64::MAX, 10),
        (i64::MIN, 10),
    ] {
        let bytes = written(|output| output.signed(value));
        assert_eq!(ByteReader::new(&bytes).signed(), Ok(value));
        assert_eq!(bytes.len(), length, "{value}");
    }
    for value in [0.0, -0.0, 0.1, f64::MAX, f64::NEG_INFINITY, f64::NAN] {
        let bytes = written(|output| output.double(value));
        let read = ByteReader::new(&bytes).double().map(f64::to_bits);
        assert_eq!(read, Ok(value.to_bits()));
    }
}

#[test]
fn text_comes_back_with_every_code_unit() {
    let of = |units: &[u16]| Utf16String::from_utf16(units);
    for text in [
        of(&[]),
        Utf16String::from_utf8("title"),
        Utf16String::from_utf8("a title in Latin-1: déjà vu"),
        Utf16String::from_utf8("заголовок 📄"),
        of(&[0xd83d]),
        of(&[0xdcc4, 0xd83d, 0, 0xffff]),
    ] {
        let bytes = written(|output| output.text(text.as_units()));
        let mut input = ByteReader::new(&bytes);
        assert_eq!((input.text(), input.is_at_end()), (Ok(text), true));
    }
}

#[test]
fn a_length_or_a_number_that_cannot_be_is_an_error() {
    let huge = written(|output| output.unsigned(u64::MAX));
    let long = written(|output| output.unsigned(1 << 40));
    for bytes in [&huge, &long] {
        let input = || ByteReader::new(bytes);
        assert!(input().count().is_err());
        assert!(input().index().is_err());
        assert!(input().length_and_bytes().is_err());
        assert!(input().name().is_err());
        assert!(input().text().is_err());
    }
    for bytes in [
        &[0xff; 9][..],
        &[0xff; 10],
        &[0xff; 20],
        &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 2],
    ] {
        assert!(ByteReader::new(bytes).unsigned().is_err(), "{bytes:?}");
    }
    assert!(ByteReader::new(&[2]).boolean().is_err());
    assert!(ByteReader::new(&[1, 0xff]).name().is_err());
}
