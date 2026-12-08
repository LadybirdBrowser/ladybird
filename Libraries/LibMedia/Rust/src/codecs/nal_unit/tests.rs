/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

#[test]
fn annex_b_nal_units_are_found_between_start_codes() {
    // Leading zeros and a four-byte start code, a three-byte one, and trailing zero bytes, which belong to no NAL unit.
    let stream: [u8; 17] = [
        0x00, 0x00, 0x00, 0x00, 0x01, 0x09, 0xf0, 0x00, 0x00, 0x01, 0x68, 0xcb, 0x8c, 0xb2, 0x00, 0x00, 0x00,
    ];
    let mut iterator = AnnexBNALUnitIterator::new(&stream);
    let first = iterator.next();
    assert!(first.is_some());
    assert!(first.unwrap() == &stream[5..7]);
    let second = iterator.next();
    assert!(second.is_some());
    assert!(second.unwrap() == &stream[10..14]);
    assert!(iterator.next().is_none());

    let no_start_code: [u8; 3] = [0x09, 0xf0, 0x00];
    assert!(AnnexBNALUnitIterator::new(&no_start_code).next().is_none());
}

#[test]
fn nal_unit_iterator_distinguishes_end_from_invalid_lengths() {
    for length_size in [1u8, 2, 3, 4] {
        let data: [u8; 6] = [0, 0, 0, 2, 0x67, 0x80];
        let framed = &data[4 - usize::from(length_size)..];
        let mut iterator = NALUnitIterator::new(framed, length_size);
        let nal_unit = iterator.next();
        assert!(nal_unit.is_some());
        if let Some(nal_unit) = nal_unit {
            assert_eq!(nal_unit, &data[4..]);
        }
        assert!(iterator.next().is_none());
        assert!(!iterator.has_error());

        let mut truncated = NALUnitIterator::new(&framed[..framed.len() - 1], length_size);
        assert!(truncated.next().is_none());
        assert!(truncated.has_error());
    }
    let trailing_length_byte: [u8; 1] = [0];
    let mut trailing = NALUnitIterator::new(&trailing_length_byte, 4);
    assert!(trailing.next().is_none());
    assert!(trailing.has_error());
    let mut zero_length = NALUnitIterator::new(&trailing_length_byte, 1);
    assert!(zero_length.next().is_none());
    assert!(zero_length.has_error());
    for length_size in [0u8, 5] {
        let mut invalid = NALUnitIterator::new(&[], length_size);
        assert!(invalid.next().is_none());
        assert!(invalid.has_error());
    }
    let mut empty = NALUnitIterator::new(&[], 4);
    assert!(empty.next().is_none());
    assert!(!empty.has_error());
}
