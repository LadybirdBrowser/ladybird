/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::audio_frames::FrameHeader as _;

#[test]
fn frame_header_describes_a_version_1_layer_iii_frame() {
    // The first frame of buffered-ranges/tone.mp3: 128 kbps, 48000 Hz, stereo.
    let bytes: [u8; 4] = [0xFF, 0xFB, 0x94, 0x00];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.layer, 3);
    assert_eq!(header.sample_rate, 48000);
    assert_eq!(header.channel_count, 2);
    assert_eq!(header.sample_count, 1152);
    assert_eq!(header.frame_byte_size, 384);
    assert!(!header.has_crc);
}

#[test]
fn frame_header_reads_the_protection_bit() {
    // The protection bit is clear when the frame carries a CRC.
    let protected_frame: [u8; 4] = [0xFF, 0xFA, 0x94, 0x00];

    let header = FrameHeader::parse(&protected_frame);
    assert!(header.is_some());
    let header = header.unwrap();
    assert!(header.has_crc);
    assert_eq!(header.frame_byte_size, 384);
}

#[test]
fn frame_header_counts_the_padding_slot() {
    // The same frame with its padding bit set occupies one more byte.
    let bytes: [u8; 4] = [0xFF, 0xFB, 0x96, 0x00];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    assert_eq!(header.unwrap().frame_byte_size, 385);
}

#[test]
fn frame_header_reads_the_channel_mode() {
    // Channel mode 0b11 is the only one describing a single channel.
    let single_channel: [u8; 4] = [0xFF, 0xFB, 0x94, 0xC0];
    assert_eq!(FrameHeader::parse(&single_channel).unwrap().channel_count, 1);

    let dual_channel: [u8; 4] = [0xFF, 0xFB, 0x94, 0x80];
    assert_eq!(FrameHeader::parse(&dual_channel).unwrap().channel_count, 2);
}

#[test]
fn frame_header_describes_a_version_2_layer_iii_frame() {
    // MPEG-2 halves the samples a Layer III frame carries.
    let bytes: [u8; 4] = [0xFF, 0xF3, 0x94, 0x00];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.sample_rate, 24000);
    assert_eq!(header.sample_count, 576);
    assert_eq!(header.layer, 3);
}

#[test]
fn frame_header_rejects_reserved_and_truncated_values() {
    let no_sync: [u8; 4] = [0xFF, 0x1B, 0x94, 0x00];
    assert!(FrameHeader::parse(&no_sync).is_none());

    let reserved_version: [u8; 4] = [0xFF, 0xEB, 0x94, 0x00];
    assert!(FrameHeader::parse(&reserved_version).is_none());

    let reserved_layer: [u8; 4] = [0xFF, 0xF9, 0x94, 0x00];
    assert!(FrameHeader::parse(&reserved_layer).is_none());

    let free_bitrate: [u8; 4] = [0xFF, 0xFB, 0x04, 0x00];
    assert!(FrameHeader::parse(&free_bitrate).is_none());

    let reserved_sample_rate: [u8; 4] = [0xFF, 0xFB, 0x9C, 0x00];
    assert!(FrameHeader::parse(&reserved_sample_rate).is_none());

    let header: [u8; 4] = [0xFF, 0xFB, 0x94, 0x00];
    assert!(FrameHeader::parse(&header[..3]).is_none());
}
