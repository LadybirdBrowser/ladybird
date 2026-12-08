/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

fn version_2_header(version: u8, flags: u8, size: [u8; 4]) -> [u8; 10] {
    [b'I', b'D', b'3', version, 0, flags, size[0], size[1], size[2], size[3]]
}

#[test]
fn version_2_tag_size_covers_the_header_and_its_contents() {
    let header = version_2_header(3, 0, [0, 0, 2, 1]);
    assert_eq!(version_2_tag_size(&header), Some(10 + 257));
}

#[test]
fn version_2_tag_size_includes_the_footer_it_declares() {
    let with_footer = version_2_header(4, 0x10, [0, 0, 0, 20]);
    assert_eq!(version_2_tag_size(&with_footer), Some(10 + 20 + 10));

    // The footer only exists from version 4 onwards, so the same flag means nothing before it.
    let without_footer = version_2_header(3, 0x10, [0, 0, 0, 20]);
    assert_eq!(version_2_tag_size(&without_footer), Some(10 + 20));
}

#[test]
fn version_2_tag_size_rejects_bytes_that_only_look_like_a_tag() {
    let audio: [u8; 10] = [0xFF, 0xF1, 0x4C, 0xA0, 0x01, 0xA0, 0x00, 0x21, 0x20, 0x03];
    assert!(version_2_tag_size(&audio).is_none());

    let unknown_version = version_2_header(0xFF, 0, [0, 0, 0, 20]);
    assert!(version_2_tag_size(&unknown_version).is_none());

    // A size byte may not use its most significant bit.
    let unsynchronized_size = version_2_header(4, 0, [0, 0, 0x80, 20]);
    assert!(version_2_tag_size(&unsynchronized_size).is_none());

    let truncated = version_2_header(4, 0, [0, 0, 0, 20]);
    assert!(version_2_tag_size(&truncated[..9]).is_none());
}
