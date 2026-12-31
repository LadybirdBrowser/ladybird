/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoder_error::DecoderErrorCategory;

fn crc_8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
        }
    }
    crc
}

// The stream marker, then a STREAMINFO block for 44.1 kHz 16-bit stereo in blocks of 4096 samples.
fn flac_codec_initialization_data() -> Vec<u8> {
    let mut data = b"fLaC".to_vec();
    data.extend_from_slice(&[0x80, 0, 0, flac::STREAM_INFO_SIZE as u8]);
    let mut stream_info = [0u8; flac::STREAM_INFO_SIZE];
    stream_info[..4].copy_from_slice(&[0x10, 0x00, 0x10, 0x00]);
    stream_info[10..14].copy_from_slice(&[0x0A, 0xC4, 0x42, 0xF0]);
    data.extend_from_slice(&stream_info);
    data
}

#[test]
fn a_codec_without_a_packet_duration_parser_parses_no_durations() {
    let mut parser = AudioPacketDurationParser::create(CodecID::AAC, &[]).unwrap();
    assert!(!parser.parses_durations());
    assert_eq!(
        parser.parse_duration_in_samples_of_packet(&[0]).unwrap_err().category(),
        DecoderErrorCategory::NotImplemented
    );
}

#[test]
fn opus_packet_durations_are_counted_at_48_khz() {
    let mut parser = AudioPacketDurationParser::create(CodecID::Opus, &[]).unwrap();
    assert!(parser.parses_durations());

    // A code 0 packet of one 20ms CELT-only frame.
    let packet = [31 << 3];
    assert_eq!(parser.parse_duration_in_samples_of_packet(&packet).unwrap(), 960);
    let mut cursor = ReadonlyBytesCursor::new(&packet);
    assert_eq!(
        parser.parse_duration(&mut cursor, packet.len()).unwrap(),
        Duration::from_milliseconds(20)
    );
}

#[test]
fn flac_packet_durations_are_the_block_size_at_the_stream_sample_rate() {
    let mut parser = AudioPacketDurationParser::create(CodecID::FLAC, &flac_codec_initialization_data()).unwrap();
    assert!(parser.parses_durations());

    // A frame header for a block of 4096 16-bit stereo samples at 44.1 kHz, as the first frame of the stream.
    let mut frame = vec![0xFF, 0xF8, 0xC9, 0x18, 0x00];
    frame.push(crc_8(&frame));
    assert_eq!(parser.parse_duration_in_samples_of_packet(&frame).unwrap(), 4096);
    let mut cursor = ReadonlyBytesCursor::new(&frame);
    assert_eq!(
        parser.parse_duration(&mut cursor, frame.len()).unwrap(),
        Duration::from_time_units(4096, 1, 44100)
    );

    let mut frame_with_a_damaged_header = frame;
    frame_with_a_damaged_header[5] ^= 0xFF;
    assert_eq!(
        parser
            .parse_duration_in_samples_of_packet(&frame_with_a_damaged_header)
            .unwrap_err()
            .category(),
        DecoderErrorCategory::Corrupted
    );
}

#[test]
fn creation_refuses_codec_initialization_data_that_lacks_the_headers() {
    for codec_id in [CodecID::Vorbis, CodecID::FLAC] {
        assert_eq!(
            AudioPacketDurationParser::create(codec_id, &[]).unwrap_err().category(),
            DecoderErrorCategory::Corrupted
        );
    }
}

#[test]
fn packet_duration_for_aac_mp3_and_pcm() {
    let mut aac = AudioPacketDurationParser::create(CodecID::AAC, &[0x12, 0x10]).unwrap();
    assert_eq!(aac.parse_duration_in_samples_of_packet(&[0]).unwrap(), 1024);
    let mut mp3 = AudioPacketDurationParser::create(CodecID::MP3, &[]).unwrap();
    assert_eq!(
        mp3.parse_duration_in_samples_of_packet(&[0xff, 0xfb, 0x50, 0xc4])
            .unwrap(),
        1152
    );
    assert_eq!(mp3.samples_per_second(), 44100);
    assert!(mp3.parse_duration_in_samples_of_packet(&[0xff]).is_err());
    let mut pcm = AudioPacketDurationParser::pcm(6, 48000);
    assert_eq!(pcm.parse_duration_in_samples_of_packet(&[0; 18]).unwrap(), 3);
    assert!(pcm.parse_duration_in_samples_of_packet(&[0; 17]).is_err());
}
