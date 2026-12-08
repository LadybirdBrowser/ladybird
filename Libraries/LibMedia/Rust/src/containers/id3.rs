/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;

pub const VERSION_2_HEADER_SIZE: usize = 10;

// The bytes an ID3v2 tag occupies, for streams that carry one ahead of the audio a demuxer is looking for.
// https://mutagen-specs.readthedocs.io/en/latest/id3/id3v2.4.0-structure.html
pub fn version_2_tag_size(bytes: &[u8]) -> Option<usize> {
    const UNKNOWN_VERSION: u8 = 0xFF;
    const FIRST_VERSION_WITH_FOOTER: u8 = 4;
    const FOOTER_PRESENT_FLAG: u8 = 0x10;
    const FOOTER_SIZE: usize = 10;
    const SIZE_BYTE_COUNT: usize = 4;

    let mut reader = BitReader::new(bytes);

    for character in b"ID3" {
        if reader.read_bits::<u8>(8) != *character {
            return None;
        }
    }

    let version = reader.read_bits::<u8>(8);
    let revision = reader.read_bits::<u8>(8);
    if version == UNKNOWN_VERSION || revision == UNKNOWN_VERSION {
        return None;
    }
    let flags = reader.read_bits::<u8>(8);

    let mut size: usize = 0;
    for _ in 0..SIZE_BYTE_COUNT {
        // Each size byte leaves its most significant bit clear so that a tag cannot be mistaken for a sync code.
        if reader.read_bit() {
            return None;
        }
        size = (size << 7) | usize::from(reader.read_bits::<u8>(7));
    }
    if reader.has_overrun() {
        return None;
    }
    size = size.wrapping_add(VERSION_2_HEADER_SIZE);

    if version >= FIRST_VERSION_WITH_FOOTER && (flags & FOOTER_PRESENT_FLAG) != 0 {
        size = size.wrapping_add(FOOTER_SIZE);
    }

    Some(size)
}

#[cfg(test)]
mod tests;
