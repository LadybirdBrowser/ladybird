/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Find the first byte that needs the attention of the URL parser.

use super::percent_encoding::PercentEncodeSet;

const fn domain_delimiters(uppercase: bool) -> Delimiters {
    let mut table = [true; 256];
    let mut i = 0;
    while i < 128 {
        table[i] = super::host::is_forbidden_domain_code_point(i as u8 as char)
            || (uppercase && (i as u8).is_ascii_uppercase());
        i += 1;
    }
    Delimiters::new(table)
}

pub(super) const TAB_OR_NEWLINE: Delimiters = Delimiters::new({
    let mut table = [false; 256];
    table[b'\t' as usize] = true;
    table[b'\n' as usize] = true;
    table[b'\r' as usize] = true;
    table
});

pub(super) const HOST: Delimiters = domain_delimiters(false);
pub(super) const LOWERCASE_HOST: Delimiters = domain_delimiters(true);
const NON_SPECIAL_PATH: Delimiters<true> = Delimiters::new(PercentEncodeSet::Path.table());
pub(super) const PATH: Delimiters<true> = Delimiters::new({
    let mut table = PercentEncodeSet::Path.table();
    table[b'\\' as usize] = true;
    table
});
pub(super) const OPAQUE_PATH: Delimiters = Delimiters::new({
    let mut table = PercentEncodeSet::C0Control.table();
    table[b'?' as usize] = true;
    table[b'#' as usize] = true;
    table
});
pub(super) const USERINFO: Delimiters = Delimiters::new(PercentEncodeSet::Userinfo.table());
pub(super) const QUERY: Delimiters = Delimiters::new(PercentEncodeSet::SpecialQuery.table());
pub(super) const FRAGMENT: Delimiters = Delimiters::new(PercentEncodeSet::Fragment.table());

// Two overlapping half-width loads cover a short input without reading
// past either end. Ignore the duplicate bits from the second half. For path
// masks the overlap also supplies the previous byte at a segment boundary.
#[inline(always)]
fn overlapping_mask<const HALF: usize, const LANES: usize>(bytes: &[u8], mask: impl Fn(&[u8; LANES]) -> u64) -> u64 {
    let chunks = [
        *bytes.first_chunk::<HALF>().unwrap(),
        *bytes.last_chunk::<HALF>().unwrap(),
    ];
    let bits = mask(chunks.as_flattened().first_chunk().unwrap());
    merge_masks::<HALF>(bits, bytes.len())
}

#[inline]
fn merge_masks<const HALF: usize>(bits: u64, len: usize) -> u64 {
    let low = (1 << HALF) - 1;
    (bits & low) | ((((bits >> HALF) & low) << (len - HALF)) & !low)
}

#[inline]
fn short_mask(bytes: &[u8], mask: impl Fn(&[u8; 16]) -> u32) -> u32 {
    overlapping_mask::<8, 16>(bytes, |chunk| u64::from(mask(chunk))) as u32
}

#[inline]
fn quarter_mask(bytes: &[u8], mask: impl Fn(&[u8; 16]) -> u32) -> u32 {
    let chunks = [
        *bytes.first_chunk::<4>().unwrap(),
        *bytes.last_chunk::<4>().unwrap(),
        [0; 4],
        [0; 4],
    ];
    let bits = mask(chunks.as_flattened().first_chunk().unwrap());
    merge_masks::<4>(u64::from(bits), bytes.len()) as u32
}

/// A set of ASCII delimiters, with a single rule for all non-ASCII bytes.
pub(super) struct Delimiters<const PATH: bool = false> {
    scalar: [u8; 256],
    low: [u8; 16],
    high: [u8; 16],
}

impl<const PATH: bool> Delimiters<PATH> {
    pub(super) const fn new(scalar: [bool; 256]) -> Self {
        // A low nibble selects a bitset of high nibbles which continue
        // the run. A zero intersection therefore identifies a delimiter.
        let mut low = [0; 16];
        let mut i = 0;
        while i < 128 {
            if !scalar[i] {
                low[i & 15] |= 1 << (i >> 4);
            }
            i += 1;
        }
        let mut high = [1, 2, 4, 8, 16, 32, 64, 128, 0, 0, 0, 0, 0, 0, 0, 0];
        while i < 256 {
            assert!(scalar[i] == scalar[128]);
            if !scalar[i] {
                assert!(low[i & 15] != 0);
                high[i >> 4] = 0xff;
            }
            i += 1;
        }
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            if scalar[i] {
                table[i] = 0xff;
            }
            i += 1;
        }
        // The high bit marks unconditional delimiters for mask64.
        // On the scalar path a separate value marks segment candidates.
        if PATH {
            table[b'.' as usize] = 1;
            table[b'%' as usize] = 1;
        }
        Self {
            scalar: table,
            low,
            high,
        }
    }

    #[inline]
    pub(super) fn find(&self, bytes: &[u8]) -> usize {
        #[cfg(target_feature = "avx512vbmi")]
        if bytes.len() >= 32 {
            if bytes.len() >= 64 {
                return self.find_vector(bytes, |chunk| self.mask64(chunk));
            }
            let hits = overlapping_mask::<32, 64>(bytes, |chunk| self.mask64(chunk));
            return (hits.trailing_zeros() as usize).min(bytes.len());
        }
        self.find_short(bytes)
    }

    // Most hosts fit in 32 bytes, even when the remaining URL is long.
    #[inline]
    pub(super) fn find_short(&self, bytes: &[u8]) -> usize {
        #[cfg(target_feature = "avx2")]
        if bytes.len() >= 16 {
            if bytes.len() >= 32 {
                return self.find_vector(bytes, |chunk| u64::from(self.mask32(chunk)));
            }
            let hits = overlapping_mask::<16, 32>(bytes, |chunk| u64::from(self.mask32(chunk))) as u32;
            return (hits.trailing_zeros() as usize).min(bytes.len());
        }
        if cfg!(any(
            target_feature = "ssse3",
            target_feature = "neon",
            target_feature = "simd128"
        )) && bytes.len() >= 16
        {
            return self.find_vector(bytes, |chunk| u64::from(self.mask16(chunk)));
        }
        if cfg!(any(
            target_feature = "ssse3",
            target_feature = "neon",
            target_feature = "simd128"
        )) && bytes.len() >= 8
        {
            let hits = short_mask(bytes, |chunk| self.mask16(chunk));
            return hits.trailing_zeros().min(bytes.len() as u32) as usize;
        }
        if !PATH
            && cfg!(any(
                target_feature = "ssse3",
                target_feature = "neon",
                target_feature = "simd128"
            ))
            && bytes.len() >= 4
        {
            let hits = quarter_mask(bytes, |chunk| self.mask16(chunk));
            return hits.trailing_zeros().min(bytes.len() as u32) as usize;
        }
        bytes
            .iter()
            .enumerate()
            .position(|(i, &b)| {
                let tag = self.scalar[b as usize];
                tag != 0 && (!PATH || tag == 255 || (i != 0 && bytes[i - 1] == b'/'))
            })
            .unwrap_or(bytes.len())
    }

    #[inline]
    fn find_vector<const N: usize>(&self, bytes: &[u8], mask: impl Fn(&[u8; N]) -> u64) -> usize {
        let mut offset = 0;
        loop {
            let hits = mask(bytes[offset..].first_chunk::<N>().unwrap());
            if hits != 0 {
                return offset + hits.trailing_zeros() as usize;
            }
            // Overlap the last full block so we never read beyond the slice.
            if offset == bytes.len() - N {
                return bytes.len();
            }
            // For a path, overlap by one byte so that a slash in the
            // last lane can introduce a dot segment in the next block.
            offset = (offset + N - usize::from(PATH)).min(bytes.len() - N);
        }
    }

    #[cfg(target_feature = "avx512vbmi")]
    #[inline]
    pub(super) fn mask64(&self, chunk: &[u8; 64]) -> u64 {
        use wide::{ShuffleExt, u8x64};
        // One two-table byte permutation looks up all 128 ASCII bytes at
        // once. The input's high bits identify the non-ASCII bytes.
        let x = u8x64::from_array(*chunk);
        let table = self.scalar.as_chunks::<64>().0;
        let hits = [u8x64::from_array(table[0]), u8x64::from_array(table[1])].shuffle_wrapping(x);
        let hits = if self.scalar[128] != 0 { hits | x } else { hits & !x }.to_bitmask();
        if PATH {
            let starts = x.simd_eq(b'/').to_bitmask() << 1;
            hits | (starts & (x.simd_eq(b'.') | x.simd_eq(b'%')).to_bitmask())
        } else {
            hits
        }
    }

    #[inline]
    pub(super) fn matches16(&self, x: wide::u8x16) -> wide::u8x16 {
        use wide::u8x16;
        let low = u8x16::from_array(self.low).shuffle(x & u8x16::splat(15));
        let high = u8x16::from_array(self.high).shuffle(x >> 4u32);
        (low & high).simd_eq(0)
    }

    #[inline]
    fn mask16(&self, chunk: &[u8; 16]) -> u32 {
        let x = wide::u8x16::from_array(*chunk);
        let hits = self.matches16(x);
        if PATH {
            let previous = x.shuffle(wide::u8x16::from_array([
                0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14,
            ]));
            let dots = x.simd_eq(b'.') | x.simd_eq(b'%');
            (hits | (previous.simd_eq(b'/') & dots)).to_bitmask()
        } else {
            hits.to_bitmask()
        }
    }

    #[cfg(target_feature = "avx2")]
    #[inline]
    fn mask32(&self, chunk: &[u8; 32]) -> u32 {
        use wide::u8x32;
        let x = u8x32::from_array(*chunk);
        let low = u8x32::from([self.low; 2].as_flattened()).swizzle_half_relaxed(x & u8x32::splat(15));
        let high = u8x32::from([self.high; 2].as_flattened()).swizzle_half_relaxed(x >> 4u32);
        let hits = (low & high).simd_eq(0).to_bitmask();
        if PATH {
            // A dot or percent-encoded dot can only change a path at the start of a
            // segment. The caller handles the first byte of the input.
            let starts = x.simd_eq(b'/').to_bitmask() << 1;
            hits | (starts & (x.simd_eq(b'.') | x.simd_eq(b'%')).to_bitmask())
        } else {
            hits
        }
    }
}

// Inside a vector only consider dots and percent signs preceded
// by a slash. Check the first segment separately so a run of percent
// signs cannot repeatedly stop the scan at the first lane.
#[inline(always)]
pub(super) fn path_delimiter(input: &[u8], index: usize, special: bool) -> usize {
    match input.get(index) {
        Some(b'?' | b'#') | None => return index,
        Some(b'.' | b'%') if index == 0 || input[index - 1] == b'/' || (special && input[index - 1] == b'\\') => {
            return index;
        }
        _ => (),
    }
    let table = if special { &PATH } else { &NON_SPECIAL_PATH };
    index + table.find(&input[index..])
}

// Keep the extra checks for dot and percent-encoded dot segments
// out of the scan for a path that needs no normalization.
#[inline(always)]
pub(super) fn scan_path(input: &[u8], index: usize, special: bool) -> usize {
    let end = match input.get(index) {
        Some(b'?' | b'#') | None => return index,
        Some(b'.' | b'%')
            if (index == 0 || input[index - 1] == b'/' || (special && input[index - 1] == b'\\'))
                && dot_segment(&input[index..], special).is_some() =>
        {
            return index;
        }
        _ => {
            let table = if special { &PATH } else { &NON_SPECIAL_PATH };
            index + table.find(&input[index..])
        }
    };
    if matches!(input.get(end), Some(b'.' | b'%')) {
        return scan_dot_segments(input, end, special);
    }
    end
}

#[inline(never)]
fn scan_dot_segments(input: &[u8], mut index: usize, special: bool) -> usize {
    let table = if special { &PATH } else { &NON_SPECIAL_PATH };
    loop {
        if dot_segment(&input[index..], special).is_some() {
            return index;
        }
        index += 1;
        index += table.find(&input[index..]);
        if !matches!(input.get(index), Some(b'.' | b'%')) {
            return index;
        }
    }
}

#[inline]
pub(super) fn dot_segment(input: &[u8], special: bool) -> Option<(usize, bool)> {
    #[inline]
    fn strip_dot(bytes: &[u8]) -> Option<&[u8]> {
        match bytes {
            [b'.', rest @ ..] | [b'%', b'2', b'e' | b'E', rest @ ..] => Some(rest),
            _ => None,
        }
    }
    let rest = strip_dot(input)?;
    let second = strip_dot(rest);
    let tail = second.unwrap_or(rest);
    let separator =
        matches!(tail.first(), None | Some(b'/' | b'?' | b'#')) || (special && tail.first() == Some(&b'\\'));
    separator.then_some((input.len() - tail.len(), second.is_some()))
}

// Find the (parents + 1)th slash from the right. Once a block contains
// the desired slash, discard one set bit for each intervening directory.
pub(super) fn directory_end(mut path: &[u8], mut parents: usize) -> usize {
    #[inline]
    fn select(mut mask: u32, mut index: usize) -> usize {
        while index != 0 {
            mask ^= 0x8000_0000 >> mask.leading_zeros();
            index -= 1;
        }
        31 - mask.leading_zeros() as usize
    }
    #[cfg(target_feature = "avx2")]
    while let Some((head, block)) = path.split_last_chunk::<32>() {
        let mask = wide::u8x32::from_array(*block).simd_eq(b'/').to_bitmask();
        let count = mask.count_ones() as usize;
        if count > parents {
            return head.len() + select(mask, parents);
        }
        parents -= count;
        path = head;
    }
    if cfg!(any(
        target_feature = "sse2",
        target_feature = "neon",
        target_feature = "simd128"
    )) {
        while let Some((head, block)) = path.split_last_chunk::<16>() {
            let mask = wide::u8x16::from_array(*block).simd_eq(b'/').to_bitmask();
            let count = mask.count_ones() as usize;
            if count > parents {
                return head.len() + select(mask, parents);
            }
            parents -= count;
            path = head;
        }
    }
    if cfg!(any(
        target_feature = "sse2",
        target_feature = "neon",
        target_feature = "simd128"
    )) && path.len() >= 8
    {
        let mask = short_mask(path, |chunk| wide::u8x16::from_array(*chunk).simd_eq(b'/').to_bitmask());
        return if mask.count_ones() as usize > parents {
            select(mask, parents)
        } else {
            0
        };
    }
    for (i, &byte) in path.iter().enumerate().rev() {
        if byte == b'/' {
            if parents == 0 {
                return i;
            }
            parents -= 1;
        }
    }
    0
}

// Drop marked lanes and store the retained bytes contiguously.
// The second 8-byte write can overlap the unused part of the first.
#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline(always)]
pub(super) fn compact_block(v: wide::u8x16, mask: u32, dst: &mut [u8]) -> usize {
    use wide::{bytemuck::cast, u8x16};
    static COMPACT: [[u8; 8]; 256] = {
        let mut table = [[0; 8]; 256];
        let mut mask = 0;
        while mask < 256 {
            let mut index = 0;
            let mut lane = 0;
            while lane < 8 {
                if mask & (1 << lane) == 0 {
                    table[mask][index] = lane;
                    index += 1;
                }
                lane += 1;
            }
            mask += 1;
        }
        table
    };
    let low = (mask & 255) as usize;
    let high = (mask >> 8) as usize;
    let indices = u8x16::from_array(cast([COMPACT[low], COMPACT[high].map(|i| i + 8)]));
    let [a, b]: [[u8; 8]; 2] = cast(v.shuffle(indices));
    let mid = 8 - low.count_ones() as usize;
    dst[..8].copy_from_slice(&a);
    dst[mid..mid + 8].copy_from_slice(&b);
    16 - mask.count_ones() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiter_masks_match_scalar_tables() {
        // Exercise both halves of every lookup table, the scalar tail and
        // the overlap of the final vector with the preceding one.
        for delimiters in [
            &LOWERCASE_HOST,
            &HOST,
            &TAB_OR_NEWLINE,
            &USERINFO,
            &OPAQUE_PATH,
            &QUERY,
            &FRAGMENT,
        ] {
            for length in [1, 7, 8, 9, 12, 14, 15, 16, 17, 31, 32, 33, 63, 64, 65, 93, 128, 137] {
                let mut bytes = vec![b'a'; length];
                for index in [0, length / 2, length - 1] {
                    for byte in 0..=u8::MAX {
                        bytes[index] = byte;
                        let expected = if delimiters.scalar[byte as usize] != 0 {
                            index
                        } else {
                            length
                        };
                        assert_eq!(delimiters.find(&bytes), expected, "{length} {index} {byte}");
                        assert_eq!(delimiters.find_short(&bytes), expected, "{length} {index} {byte}");
                    }
                    bytes[index] = b'a';
                }
            }
        }
    }

    #[test]
    fn dot_segments_at_block_boundaries() {
        for prefix_length in 0..=130 {
            let prefix = "a".repeat(prefix_length);
            for dot in [".", "..", "%2e", ".%2E", "%2e.", "%2E%2e"] {
                let text = format!("{prefix}/{dot}/file");
                assert_eq!(scan_path(text.as_bytes(), 0, true), prefix_length + 1);
                let text = format!("{prefix}/{dot}?q");
                assert_eq!(scan_path(text.as_bytes(), 0, true), prefix_length + 1);
                let text = format!("{prefix}/{dot}.txt");
                assert_eq!(scan_path(text.as_bytes(), 0, true), text.len());
                let text = format!("{prefix}z{dot}/file");
                assert_eq!(scan_path(text.as_bytes(), 0, true), text.len());
            }
        }
        assert_eq!(scan_path(b"%2e\\dir", 0, true), 0);
        assert_eq!(scan_path(b"%2e\\dir", 0, false), 7);
    }

    #[test]
    fn path_runs_and_chunk_overlap() {
        for length in 0..=160 {
            for fill in *b".%a" {
                let mut bytes = vec![fill; length];
                bytes.extend_from_slice(b"/%2E%2e/x");
                let expected = if fill == b'.' && matches!(length, 1 | 2) {
                    0
                } else {
                    length + 1
                };
                assert_eq!(scan_path(&bytes, 0, true), expected);
                bytes[length] = b'\\';
                assert_eq!(scan_path(&bytes, 0, false), bytes.len());
                assert_eq!(scan_path(&bytes, length + 1, true), length + 1);
            }
        }
    }

    #[test]
    fn directory_end_matches_reverse_search() {
        let path = "/some/path//with/many/segments/".repeat(6);
        for length in 0..=path.len() {
            let bytes = &path.as_bytes()[..length];
            let mut slashes = bytes.iter().enumerate().rev().filter(|&(_, &byte)| byte == b'/');
            for parents in 0..=45 {
                let expected = slashes.next().map(|(i, _)| i).unwrap_or(0);
                assert_eq!(
                    directory_end(bytes, parents),
                    expected,
                    "length {length} parents {parents}"
                );
            }
        }
    }
}
