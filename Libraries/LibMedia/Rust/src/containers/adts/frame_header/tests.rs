/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::audio_frames::FrameHeader as _;

#[test]
fn frame_header_describes_an_mpeg_4_low_complexity_frame() {
    // The first frame of a 48 kHz stereo AAC-LC stream muxed by FFmpeg.
    let bytes: [u8; 7] = [0xFF, 0xF1, 0x4C, 0x80, 0x31, 0x1F, 0xFC];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.version, MPEGVersion::Version4);
    assert_eq!(header.audio_object_type, 2);
    assert_eq!(header.sample_rate, 48000);
    assert_eq!(header.channel_count, 2);
    assert_eq!(header.sample_count, 1024);
    assert_eq!(header.frame_byte_size, 392);
    assert_eq!(header.block_count, 1);
    assert!(!header.has_crc);
    assert_eq!(header.payload_offset(), 7);
}

#[test]
fn frame_header_describes_an_mpeg_2_high_efficiency_frame() {
    // High Efficiency AAC describes itself at the sample rate of its core, which is half of what it
    // decodes to, so a frame still covers 1024 samples of the rate the header names.
    let bytes: [u8; 7] = [0xFF, 0xF9, 0x58, 0xA0, 0x04, 0x20, 0x00];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.version, MPEGVersion::Version2);
    assert_eq!(header.audio_object_type, 2);
    assert_eq!(header.sample_rate, 24000);
    assert_eq!(header.channel_count, 2);
    assert_eq!(header.frame_byte_size, 33);
}

#[test]
fn frame_header_reads_the_channel_configuration_across_its_two_bytes() {
    // Parametric stereo describes a single core channel, and the field spans the byte boundary.
    let bytes: [u8; 7] = [0xFF, 0xF9, 0x58, 0x60, 0x02, 0xE0, 0x00];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.channel_count, 1);
    assert_eq!(header.frame_byte_size, 23);
}

#[test]
fn frame_header_accounts_for_the_crc_that_the_protection_bit_announces() {
    // Clearing the protection bit puts a CRC between the header and the audio.
    let bytes: [u8; 7] = [0xFF, 0xF0, 0x4C, 0x80, 0x31, 0x1F, 0xFC];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert!(header.has_crc);
    assert_eq!(header.payload_offset(), 9);

    // The length the header states covers the CRC, so the audio is shorter, not the frame longer.
    assert_eq!(header.frame_byte_size, 392);
}

#[test]
fn frame_header_counts_the_blocks_a_frame_carries() {
    let bytes: [u8; 7] = [0xFF, 0xF1, 0x4C, 0x80, 0x31, 0x1F, 0xFF];

    let header = FrameHeader::parse(&bytes);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.block_count, 4);
    assert_eq!(header.sample_count, 4096);
}

#[test]
fn frame_header_declines_what_does_not_describe_a_frame() {
    // No sync code.
    let not_a_frame: [u8; 7] = [0x00, 0x00, 0x4C, 0x80, 0x31, 0x1F, 0xFC];
    assert!(FrameHeader::parse(&not_a_frame).is_none());

    // A layer other than zero is not ADTS.
    let layered: [u8; 7] = [0xFF, 0xF3, 0x4C, 0x80, 0x31, 0x1F, 0xFC];
    assert!(FrameHeader::parse(&layered).is_none());

    // Sampling frequency index 13 is reserved.
    let reserved_rate: [u8; 7] = [0xFF, 0xF1, 0x74, 0x80, 0x31, 0x1F, 0xFC];
    assert!(FrameHeader::parse(&reserved_rate).is_none());

    // Channel configuration zero leaves the layout to a configuration ADTS does not carry.
    let no_channels: [u8; 7] = [0xFF, 0xF1, 0x4C, 0x00, 0x31, 0x1F, 0xFC];
    assert!(FrameHeader::parse(&no_channels).is_none());

    // A frame that claims to be shorter than its own header describes nothing.
    let too_short: [u8; 7] = [0xFF, 0xF1, 0x4C, 0x80, 0x00, 0x3F, 0xFC];
    assert!(FrameHeader::parse(&too_short).is_none());

    // A header cut short reads past its end.
    let truncated: [u8; 4] = [0xFF, 0xF1, 0x4C, 0x80];
    assert!(FrameHeader::parse(&truncated).is_none());
}
