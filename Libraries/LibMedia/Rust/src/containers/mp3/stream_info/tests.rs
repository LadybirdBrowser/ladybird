/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::id3;
use crate::test_support::read_test_file;

fn append_big_endian(bytes: &mut Vec<u8>, value: u32) {
    for shift in [24, 16, 8, 0] {
        bytes.push((value >> shift) as u8);
    }
}

fn append_characters(bytes: &mut Vec<u8>, characters: &str) {
    bytes.extend_from_slice(characters.as_bytes());
}

// A 128 kbps 48 kHz stereo Layer III frame, whose side information places a tag at offset 36.
fn version_1_stereo_frame(tag: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; 384];
    frame[0] = 0xFF;
    frame[1] = 0xFB;
    frame[2] = 0x94;
    frame[3] = 0x00;
    frame[36..36 + tag.len()].copy_from_slice(tag);
    frame
}

// The same frame with its protection bit clear, which places a CRC before the side information.
fn version_1_stereo_frame_with_crc(tag: &[u8]) -> Vec<u8> {
    let mut frame = vec![0u8; 384];
    frame[0] = 0xFF;
    frame[1] = 0xFA;
    frame[2] = 0x94;
    frame[3] = 0x00;
    frame[38..38 + tag.len()].copy_from_slice(tag);
    frame
}

fn parse_header(frame: &[u8]) -> FrameHeader {
    let header = FrameHeader::parse(frame);
    assert!(header.is_some());
    header.unwrap()
}

#[test]
fn stream_info_reads_the_info_tag_of_a_real_file() {
    let data = read_test_file("buffered-ranges/tone.mp3");

    let tag_size = id3::version_2_tag_size(&data);
    assert_eq!(tag_size, Some(45));

    let frame = &data[tag_size.unwrap()..];
    let header = FrameHeader::parse(frame);
    assert!(header.is_some());
    let header = header.unwrap();

    let stream_info = StreamInfo::parse(frame, &header);
    assert!(stream_info.is_some());
    let stream_info = stream_info.unwrap();
    assert_eq!(stream_info.frame_count, Some(335));
    assert_eq!(stream_info.byte_count, Some(129024));
    assert!(stream_info.seek_table.is_some());
    assert_eq!(stream_info.encoder_delay, 576);
    assert_eq!(stream_info.encoder_padding, 1344);

    assert_eq!(stream_info.total_sample_count(header.sample_count), Some(385920));
}

#[test]
fn stream_info_reads_a_xing_tag_without_a_seek_table() {
    let mut tag = Vec::new();
    append_characters(&mut tag, "Xing");
    append_big_endian(&mut tag, 0x03);
    append_big_endian(&mut tag, 1000);
    append_big_endian(&mut tag, 250000);

    let frame = version_1_stereo_frame(&tag);
    let header = parse_header(&frame);

    let stream_info = StreamInfo::parse(&frame, &header);
    assert!(stream_info.is_some());
    let stream_info = stream_info.unwrap();
    assert_eq!(stream_info.frame_count, Some(1000));
    assert_eq!(stream_info.byte_count, Some(250000));
    assert!(stream_info.seek_table.is_none());
    assert_eq!(stream_info.encoder_delay, 0);
    assert_eq!(stream_info.total_sample_count(header.sample_count), Some(1152 * 1000));
}

#[test]
fn stream_info_reads_a_xing_tag_that_a_crc_displaces() {
    let mut tag = Vec::new();
    append_characters(&mut tag, "Xing");
    append_big_endian(&mut tag, 0x03);
    append_big_endian(&mut tag, 1000);
    append_big_endian(&mut tag, 250000);

    let frame = version_1_stereo_frame_with_crc(&tag);
    let header = parse_header(&frame);
    assert!(header.has_crc);

    let stream_info = StreamInfo::parse(&frame, &header);
    assert!(stream_info.is_some());
    let stream_info = stream_info.unwrap();
    assert_eq!(stream_info.frame_count, Some(1000));
    assert_eq!(stream_info.byte_count, Some(250000));
}

#[test]
fn stream_info_reads_the_encoder_delays_that_follow_the_seek_table() {
    let mut tag = Vec::new();
    append_characters(&mut tag, "Info");
    append_big_endian(&mut tag, 0x0F);
    append_big_endian(&mut tag, 100);
    append_big_endian(&mut tag, 38400);
    for index in 0..StreamInfo::SEEK_TABLE_ENTRY_COUNT {
        tag.push(index as u8);
    }
    append_big_endian(&mut tag, 0);
    append_characters(&mut tag, "LAME3.100");
    tag.extend_from_slice(&[0; 12]);
    tag.push(0x24);
    tag.push(0x05);
    tag.push(0x40);

    let frame = version_1_stereo_frame(&tag);
    let header = parse_header(&frame);

    let stream_info = StreamInfo::parse(&frame, &header);
    assert!(stream_info.is_some());
    let stream_info = stream_info.unwrap();
    assert!(stream_info.seek_table.is_some());
    assert_eq!(stream_info.seek_table.unwrap()[7], 7);
    assert_eq!(stream_info.encoder_delay, 576);
    assert_eq!(stream_info.encoder_padding, 1344);
}

#[test]
fn stream_info_reads_a_vbri_tag() {
    let mut tag = Vec::new();
    append_characters(&mut tag, "VBRI");
    tag.push(0);
    tag.push(1);
    append_big_endian(&mut tag, 0);
    append_big_endian(&mut tag, 250000);
    append_big_endian(&mut tag, 1000);

    let frame = version_1_stereo_frame(&tag);
    let header = parse_header(&frame);

    let stream_info = StreamInfo::parse(&frame, &header);
    assert!(stream_info.is_some());
    let stream_info = stream_info.unwrap();
    assert_eq!(stream_info.byte_count, Some(250000));
    assert_eq!(stream_info.frame_count, Some(1000));
}

#[test]
fn stream_info_rejects_frames_that_describe_nothing() {
    let empty: Vec<u8> = Vec::new();
    let plain_frame = version_1_stereo_frame(&empty);
    assert!(StreamInfo::parse(&plain_frame, &parse_header(&plain_frame)).is_none());

    let mut unsupported_vbri = Vec::new();
    append_characters(&mut unsupported_vbri, "VBRI");
    unsupported_vbri.push(0);
    unsupported_vbri.push(2);
    append_big_endian(&mut unsupported_vbri, 0);
    append_big_endian(&mut unsupported_vbri, 250000);
    append_big_endian(&mut unsupported_vbri, 1000);
    let vbri_frame = version_1_stereo_frame(&unsupported_vbri);
    assert!(StreamInfo::parse(&vbri_frame, &parse_header(&vbri_frame)).is_none());

    let mut tag = Vec::new();
    append_characters(&mut tag, "Xing");
    append_big_endian(&mut tag, 0x03);
    append_big_endian(&mut tag, 1000);
    append_big_endian(&mut tag, 250000);
    let truncated = version_1_stereo_frame(&tag);
    let header = parse_header(&truncated);
    assert!(StreamInfo::parse(&truncated[..44], &header).is_none());

    let mut layer_ii_header = header;
    layer_ii_header.layer = 2;
    assert!(StreamInfo::parse(&truncated, &layer_ii_header).is_none());
}
