/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IPv6 host parsing and serialization, including the stricter IPv4 suffix grammar.

use crate::url::State;
use crate::url::parser::report_validation_error;

use super::parse_ipv4_octets;

pub(in crate::url) enum Ipv6Host<'a> {
    Canonical { uppercase: bool },
    Rewritten(&'a str),
}

// https://url.spec.whatwg.org/#concept-ipv6-parser
pub(in crate::url) fn parse_ipv6_address<'a>(input: &[u8], output: &'a mut [u8; 64]) -> Option<Ipv6Host<'a>> {
    parse_ipv6_pieces(input, output)
        .map_err(|error| report_validation_error(State::Host, 0, None, error))
        .ok()
}

// Turn the four octets into two full-width hex pieces. Leading zeroes
// will be removed together with those in the rest of the address.
#[inline]
fn hex_octets(octets: [u8; 4]) -> [u8; 9] {
    const HEX: [u8; 16] = *b"0123456789abcdef";
    const PAIRS: [[u8; 2]; 256] = {
        let mut table = [[0; 2]; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = [HEX[i >> 4], HEX[i & 15]];
            i += 1;
        }
        table
    };
    let [[a, b], [c, d], [e, f], [g, h]] = octets.map(|x| PAIRS[usize::from(x)]);
    [a, b, c, d, b':', e, f, g, h]
}

fn parse_ipv6_pieces<'a>(input: &[u8], output: &'a mut [u8; 64]) -> Result<Ipv6Host<'a>, &'static str> {
    use wide::{u8x16, u8x64};
    if input.len() > 45 {
        return Err("IPv6-too-many-pieces");
    }
    if input.len() < 2 {
        return Err("IPv6-too-few-pieces");
    }
    if input[0] == b':' && input[1] != b':' {
        return Err("IPv6-invalid-compression");
    }
    let mut text = [b'0'; 64];
    text[..input.len()].copy_from_slice(input);
    let mut colons = 0u64;
    let mut dots = 0u64;
    let mut zeros = 0u64;
    let mut uppercase = false;
    if cfg!(target_feature = "avx512vbmi") {
        let chars = u8x64::from_array(text);
        let dot = chars.simd_eq(b'.');
        let numbers = chars - u8x64::splat(b'0');
        let letters = (chars | u8x64::splat(32)) - u8x64::splat(b'a');
        if !(numbers.simd_le(10) | letters.simd_lt(6) | dot).all() {
            return Err("IPv6-invalid-code-point");
        }
        colons = chars.simd_eq(b':').to_bitmask();
        dots = dot.to_bitmask();
        zeros = numbers.simd_eq(0).to_bitmask();
        uppercase = (chars & u8x64::splat(32)).simd_eq(0).any();
    } else {
        for offset in (0..input.len()).step_by(16) {
            let chars = u8x16::from_array(*text[offset..].first_chunk().unwrap());
            let dot = chars.simd_eq(b'.');
            let numbers = chars - u8x16::splat(b'0');
            let letters = (chars | u8x16::splat(32)) - u8x16::splat(b'a');
            if !(numbers.simd_le(10) | letters.simd_lt(6) | dot).all() {
                return Err("IPv6-invalid-code-point");
            }
            colons |= (chars.simd_eq(b':').to_bitmask() as u64) << offset;
            dots |= (dot.to_bitmask() as u64) << offset;
            zeros |= (numbers.simd_eq(0).to_bitmask() as u64) << offset;
            uppercase |= (chars & u8x16::splat(32)).simd_eq(0).any();
        }
    }

    let pairs = colons & (colons >> 1);
    if pairs & pairs.wrapping_sub(1) != 0 {
        return Err("IPv6-multiple-compression");
    }
    // Reserve the last two pieces before parsing the embedded decimal
    // octets so an invalid hex prefix can fail immediately.
    let mut length = input.len();
    let mut ipv4 = None;
    if dots != 0 {
        let separator = colons.checked_ilog2().ok_or("IPv6-invalid-code-point")? as usize;
        if dots.trailing_zeros() as usize <= separator {
            return Err("IPv6-invalid-code-point");
        }
        let start = separator + 1;
        ipv4 = Some(start);
        length = start + 9;
        colons |= 1 << (start + 4);
    }
    if (colons >> (length - 2)) == 2 {
        return Err("IPv6-invalid-compression");
    }
    let ends = colons | 1 << length;
    let starts = (colons << 1) | 1;
    let occupied = starts & !ends;
    let count = occupied.count_ones() as usize;
    let gap = if pairs == 0 {
        if count < 8 {
            return Err("IPv6-too-few-pieces");
        }
        if count > 8 {
            return Err("IPv6-too-many-pieces");
        }
        (8, 8)
    } else {
        if count >= 8 {
            return Err("IPv6-too-many-pieces");
        }
        let left = (occupied & (pairs - 1)).count_ones() as usize;
        (left as u8, (left + 8 - count) as u8)
    };
    if occupied & !((ends >> 1) | (ends >> 2) | (ends >> 3) | (ends >> 4)) != 0 {
        return Err("IPv6-invalid-code-point");
    }

    if let Some(start) = ipv4 {
        let octets = parse_ipv4_octets(&input[start..])?;
        text[start..length].copy_from_slice(&hex_octets(octets));
        let new = u8x16::from_array(*text[start..].first_chunk().unwrap());
        zeros = (zeros & ((1 << start) - 1)) | ((new.simd_eq(b'0').to_bitmask() as u64) << start);
    }

    // A minimal piece can only start with '0' when it is a single
    // digit. A double colon must replace at least two pieces. Isolated
    // zeroes elsewhere cannot change the preferred compression run.
    let leading = zeros & occupied;
    let trimmed = leading & !(ends >> 1);
    if dots == 0
        && trimmed == 0
        && gap.1 - gap.0 != 1
        && (leading & (leading >> 2)) == 0
        && pairs & ((leading << 1) | (leading >> 2)) == 0
    {
        return Ok(Ipv6Host::Canonical { uppercase });
    }

    // Move each start past up to three leading zeroes, retaining the
    // last digit. Keep the original text to copy all other hex digits.
    let skip = zeros & !(ends >> 1);
    let two = (trimmed << 1) & skip;
    let three = (two << 1) & skip;
    let first = occupied + trimmed + two + three;
    let end = ends & !starts;
    if first & !zeros == 0 {
        return Ok(Ipv6Host::Rewritten("[::]"));
    }
    let size = gap.1 - gap.0;
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    if first & zeros == 0 && size != 1 && length <= 16 {
        let v = u8x16::from_array(*text.first_chunk().unwrap()) | u8x16::splat(32);
        let remove = (trimmed | two | three) as u32;
        output[0] = b'[';
        crate::url::scan::compact_block(v, remove, &mut output[1..]);
        let end = 1 + length - remove.count_ones() as usize;
        output[end] = b']';
        return Ok(Ipv6Host::Rewritten(
            &crate::url::input::validated_str(output)[..end + 1],
        ));
    }
    let mut mask = (((1u16 << size) - 1) << gap.0) as u8;
    let mut selected = first & zeros;
    // Compute the position of each explicit zero in the full address.
    // For mostly-zero addresses, fill in the nonzero positions instead.
    if selected.count_ones() > 4 {
        selected = first & !zeros;
        mask = 255;
    }
    while selected != 0 {
        let bit = selected.isolate_lowest_one();
        let rank = (first & (bit - 1)).count_ones() as u8;
        let index = if rank >= gap.0 { rank + size } else { rank };
        mask ^= 1 << index;
        selected -= bit;
    }
    Ok(Ipv6Host::Rewritten(serialize_ipv6_address(
        text, first, end, gap, mask, output,
    )))
}

// https://url.spec.whatwg.org/#find-the-ipv6-address-compressed-piece-index
// Each bit records one zero piece. Compute the first longest run of at least two
// zero pieces for each possible mask. Use eight as the sentinel for no compression.
const IPV6_COMPRESS: [(u8, u8); 256] = {
    let mut table = [(8, 8); 256];
    let mut mask = 0;
    while mask < table.len() {
        let mut start = 0;
        let mut longest = 1;
        let mut i = 0;
        while i < 8 {
            if mask & (1 << i) == 0 {
                start = i + 1;
            } else if i + 1 - start > longest {
                longest = i + 1 - start;
                table[mask] = (start, i + 1);
            }
            i += 1;
        }
        mask += 1;
    }
    table
};

// https://url.spec.whatwg.org/#concept-ipv6-serializer
fn serialize_ipv6_address(
    text: [u8; 64],
    mut first: u64,
    mut ends: u64,
    gap: (u8, u8),
    zero_mask: u8,
    buffer: &mut [u8; 64],
) -> &str {
    let (start, end) = IPV6_COMPRESS[usize::from(zero_mask)];
    // The only characters without the 0x20 bit set are 'A' through 'F'.
    let text = (wide::u8x64::from_array(text) | wide::u8x64::splat(32)).to_array();
    buffer[0] = b'[';
    let mut length = 1;
    let mut i = 0;
    while i < 8 {
        if i == start {
            if i == 0 {
                buffer[length] = b':';
                length += 1;
            }
            buffer[length] = b':';
            length += 1;
            // A maximal run either includes the entire input gap
            // or does not include it at all.
            let shared = if start <= gap.0 && gap.1 <= end {
                gap.1 - gap.0
            } else {
                0
            };
            for _ in 0..end - start - shared {
                first &= first - 1;
                ends &= ends - 1;
            }
            i = end;
            continue;
        }
        if (gap.0..gap.1).contains(&i) {
            buffer[length] = b'0';
            length += 1;
        } else {
            let offset = first.trailing_zeros() as usize;
            let limit = ends.trailing_zeros() as usize;
            first &= first - 1;
            ends &= ends - 1;
            buffer[length..length + 4].copy_from_slice(&text[offset..offset + 4]);
            length += limit - offset;
        }
        i += 1;
        if i != 8 {
            buffer[length] = b':';
            length += 1;
        }
    }
    buffer[length] = b']';
    &crate::url::input::validated_str(buffer)[..length + 1]
}
