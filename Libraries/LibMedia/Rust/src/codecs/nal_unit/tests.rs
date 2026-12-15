/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codecs::{h264, h265};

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

#[test]
fn h264_and_h265_streams_without_a_configuration_record_are_in_the_format_of_annex_b() {
    assert!(configuration_is_annex_b(CodecID::H264, &[]));
    assert!(configuration_is_annex_b(CodecID::H265, &[]));
    assert!(!configuration_is_annex_b(CodecID::VP9, &[]));
    assert!(!configuration_is_annex_b(CodecID::H264, &[1]));

    // An avcC with lengthSizeMinusOne of 1 and no parameter sets.
    let avc_configuration_record: [u8; 7] = [1, 0x42, 0xc0, 0x1e, 0xfd, 0xe0, 0];
    let avc_sets = h264::parse_parameter_sets_from_configuration_record(&avc_configuration_record);
    assert_eq!(
        avc_sets.map(|sets| sets.nal_unit_framing()),
        Some(NALUnitFraming::LengthPrefixed(2))
    );
    // An hvcC with lengthSizeMinusOne of 3 and no arrays.
    let mut hevc_configuration_record = [0u8; 23];
    hevc_configuration_record[0] = 1;
    hevc_configuration_record[21] = 0x0f;
    let hevc_sets = h265::parse_parameter_sets_from_configuration_record(&hevc_configuration_record);
    assert_eq!(
        hevc_sets.map(|sets| sets.nal_unit_framing()),
        Some(NALUnitFraming::LengthPrefixed(4))
    );
}

#[test]
fn a_frame_is_split_into_the_same_nal_units_in_either_framing() {
    let first: [u8; 2] = [0x09, 0xf0];
    let second: [u8; 4] = [0x68, 0xcb, 0x8c, 0xb2];
    let mut annex_b_frame: Vec<u8> = vec![0, 0, 0, 1];
    annex_b_frame.extend_from_slice(&first);
    annex_b_frame.extend_from_slice(&[0, 0, 1]);
    annex_b_frame.extend_from_slice(&second);
    let mut length_prefixed_frame: Vec<u8> = vec![0, 2];
    length_prefixed_frame.extend_from_slice(&first);
    length_prefixed_frame.extend_from_slice(&[0, 4]);
    length_prefixed_frame.extend_from_slice(&second);

    for (data, framing) in [
        (&annex_b_frame, NALUnitFraming::AnnexB),
        (&length_prefixed_frame, NALUnitFraming::LengthPrefixed(2)),
    ] {
        let mut iterator = FrameNALUnitIterator::new(data, framing);
        assert_eq!(iterator.next(), Some(&first[..]));
        assert_eq!(iterator.next(), Some(&second[..]));
        assert_eq!(iterator.next(), None);
        assert!(!iterator.has_error());
    }

    let mut truncated = FrameNALUnitIterator::new(&length_prefixed_frame[..7], NALUnitFraming::LengthPrefixed(2));
    assert_eq!(truncated.next(), Some(&first[..]));
    assert_eq!(truncated.next(), None);
    assert!(truncated.has_error());
}

#[test]
fn annex_b_frames_are_written_with_four_byte_lengths_in_place_of_start_codes() {
    // The buffer's earlier contents are replaced, and three-byte start codes grow into four-byte lengths.
    let mut length_prefixed_frame = vec![0xaa; 32];
    let annex_b_frame: [u8; 13] = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x68, 0xcb, 0x8c, 0xb2];
    write_length_prefixed_frame_from_annex_b(&annex_b_frame, &mut length_prefixed_frame);
    assert_eq!(
        length_prefixed_frame,
        [0, 0, 0, 2, 0x09, 0xf0, 0, 0, 0, 4, 0x68, 0xcb, 0x8c, 0xb2]
    );
}
