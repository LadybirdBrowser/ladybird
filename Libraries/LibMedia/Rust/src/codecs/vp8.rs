/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::IntSize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyframeHeader {
    pub profile: u8,
    // The size of the pictures that the keyframe starts.
    pub size: IntSize,
}

// Nothing for a frame that isn't a keyframe.
pub fn parse_keyframe_header(data: &[u8]) -> Option<KeyframeHeader> {
    // RFC 6386, 9.1: A keyframe's 3-byte frame tag, whose lowest bit is 0 and whose next three bits are the version,
    // is followed by the start code 0x9d 0x01 0x2a and by the width and the height, each the lower 14 bits of a
    // 16-bit little-endian field.
    if data.len() < 10 || (data[0] & 1) != 0 || data[3] != 0x9d || data[4] != 0x01 || data[5] != 0x2a {
        return None;
    }
    let width = (i32::from(data[6]) | (i32::from(data[7]) << 8)) & 0x3fff;
    let height = (i32::from(data[8]) | (i32::from(data[9]) << 8)) & 0x3fff;
    if width == 0 || height == 0 {
        return None;
    }
    // RFC 6386, 9.1: The decoding of versions above 3 is not defined.
    let profile: u8 = (data[0] >> 1) & 0x7;
    if profile > 3 {
        return None;
    }
    Some(KeyframeHeader {
        profile,
        size: IntSize::new(width, height),
    })
}
