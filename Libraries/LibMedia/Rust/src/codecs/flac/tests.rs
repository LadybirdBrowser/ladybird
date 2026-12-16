/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;

#[test]
fn flac_isobmff_configuration_is_normalized_to_native_metadata() {
    #[rustfmt::skip]
    let configuration: [u8; 49] = [
        0, 0, 0, 0,
        0x00, 0x00, 0x00, 0x22,
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
        0x84, 0x00, 0x00, 0x03,
        b'a', b'b', b'c',
    ];

    let initialization_data = codec_initialization_data_from_isobmff_configuration(&configuration).unwrap();
    assert!(&initialization_data[0..4] == b"fLaC");
    assert!(initialization_data[4..] == configuration[4..]);
}

#[test]
fn flac_isobmff_configuration_rejects_invalid_wrapper() {
    #[rustfmt::skip]
    let configuration: [u8; 42] = [
        0, 0, 0, 0,
        0x80, 0x00, 0x00, 0x22,
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
        19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
    ];

    let mut unsupported_version = configuration;
    unsupported_version[0] = 1;
    assert!(codec_initialization_data_from_isobmff_configuration(&unsupported_version).is_err());

    let mut unsupported_flags = configuration;
    unsupported_flags[3] = 1;
    assert!(codec_initialization_data_from_isobmff_configuration(&unsupported_flags).is_err());
    assert!(codec_initialization_data_from_isobmff_configuration(&configuration[..3]).is_err());
}

#[test]
fn frame_crc_continues_over_each_part_of_a_frame() {
    // The CRC-16/UMTS check value: https://reveng.sourceforge.io/crc-catalogue/16.htm
    assert_eq!(update_frame_crc(0, b"123456789"), 0xFEE8);
    assert_eq!(update_frame_crc(update_frame_crc(0, b"1234"), b"56789"), 0xFEE8);
}

fn header_crc(bytes: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & 0x80 != 0 { 0x07 } else { 0 };
        }
    }
    crc
}

// A fixed-block-size header for frame 0 that stores its block size minus one in 16 bits and takes
// the sample rate, channels and bit depth from STREAMINFO.
fn parse_header_with_uncommon_block_size_minus_1(uncommon_block_size_minus_1: u16) -> Option<FrameInfo> {
    let mut header = vec![0xFF, 0xF8, 0x70, 0x00, 0x00];
    header.extend_from_slice(&uncommon_block_size_minus_1.to_be_bytes());
    header.push(header_crc(&header));
    let mut cursor = ReadonlyBytesCursor::new(&header);
    parse_frame_header(&mut cursor, 0xFFF8, 4096).unwrap()
}

#[test]
fn frame_header_refuses_a_block_size_larger_than_65535() {
    let frame = parse_header_with_uncommon_block_size_minus_1(0xFFFE).unwrap();
    assert_eq!(frame.block_size, 65535);
    assert!(parse_header_with_uncommon_block_size_minus_1(0xFFFF).is_none());
}
