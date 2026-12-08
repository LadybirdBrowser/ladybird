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
