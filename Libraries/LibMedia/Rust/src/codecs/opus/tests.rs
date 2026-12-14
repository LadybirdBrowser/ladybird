/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

#[test]
fn opus_isobmff_configuration_is_normalized_to_opus_head() {
    let configuration: [u8; 15] = [0, 2, 0x01, 0x02, 0x00, 0x00, 0xbb, 0x80, 0xff, 0x00, 1, 1, 1, 0, 1];
    let expected: [u8; 23] = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0x02, 0x01, 0x80, 0xbb, 0x00, 0x00, 0x00, 0xff, 1, 1, 1,
        0, 1,
    ];

    let initialization_data = codec_initialization_data_from_isobmff_configuration(&configuration).unwrap();
    assert!(*initialization_data == expected);
}

#[test]
fn opus_isobmff_configuration_rejects_invalid_wrapper() {
    let configuration: [u8; 11] = [0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    let mut unsupported_version = configuration;
    unsupported_version[0] = 1;
    assert!(codec_initialization_data_from_isobmff_configuration(&unsupported_version).is_err());
    assert!(codec_initialization_data_from_isobmff_configuration(&configuration[..10]).is_err());
}

fn duration_in_samples_of_packet(packet: &[u8]) -> DecoderErrorOr<u32> {
    let mut cursor = ReadonlyBytesCursor::new(packet);
    parse_frame_duration_in_samples(&mut cursor, packet.len())
}

#[test]
fn opus_code_3_packets_hold_between_one_frame_and_120ms_of_frames() {
    // The TOC bytes of code 3 packets in configurations 31 and 16, which are CELT-only.
    let code_3_with_20ms_frames = (31 << 3) | 3;
    let code_3_with_2_5ms_frames = (16 << 3) | 3;
    assert_eq!(
        duration_in_samples_of_packet(&[code_3_with_20ms_frames, 1]).unwrap(),
        960
    );
    assert_eq!(
        duration_in_samples_of_packet(&[code_3_with_20ms_frames, 6]).unwrap(),
        5760
    );
    assert_eq!(
        duration_in_samples_of_packet(&[code_3_with_2_5ms_frames, 48]).unwrap(),
        5760
    );

    for packet in [
        [code_3_with_20ms_frames, 0],
        [code_3_with_20ms_frames, 7],
        [code_3_with_2_5ms_frames, 49],
    ] {
        assert_eq!(
            duration_in_samples_of_packet(&packet).unwrap_err().category(),
            DecoderErrorCategory::Corrupted
        );
    }
}

#[test]
fn opus_packet_durations_follow_the_configuration_and_the_frame_count_code() {
    let code_0 = 0;
    let code_1 = 1;
    let code_2 = 2;
    // Configurations 0 and 3 hold 10ms and 60ms SILK-only frames, 16 holds 2.5ms CELT-only ones, and 31 holds 20ms
    // CELT-only ones.
    assert_eq!(duration_in_samples_of_packet(&[code_0]).unwrap(), 480);
    assert_eq!(duration_in_samples_of_packet(&[(3 << 3) | code_0]).unwrap(), 2880);
    assert_eq!(duration_in_samples_of_packet(&[(16 << 3) | code_1]).unwrap(), 240);
    assert_eq!(duration_in_samples_of_packet(&[(31 << 3) | code_2]).unwrap(), 1920);
}

#[test]
fn opus_refuses_packets_too_small_to_hold_their_frame_count() {
    let code_3 = 3;
    for packet in [&[][..], &[code_3][..]] {
        assert_eq!(
            duration_in_samples_of_packet(packet).unwrap_err().category(),
            DecoderErrorCategory::Corrupted
        );
    }
}
