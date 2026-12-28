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

const fn scheme_delimiters(uppercase: bool, preprocess: bool) -> Delimiters {
    let mut table = [true; 256];
    let mut i = 0;
    while i < 128 {
        let c = i as u8;
        table[i] = !(c.is_ascii_alphanumeric()
            || matches!(c, b'+' | b'-' | b'.')
            || (preprocess && matches!(c, b'\t' | b'\r' | b'\n')))
            || (uppercase && c.is_ascii_uppercase());
        i += 1;
    }
    Delimiters::new(table)
}
pub(super) const SCHEME_END: Delimiters = scheme_delimiters(false, false);
pub(super) const RAW_SCHEME_END: Delimiters = scheme_delimiters(false, true);
const LOWERCASE_SCHEME_END: Delimiters = scheme_delimiters(true, false);

#[inline]
pub(super) fn scheme_end(bytes: &[u8]) -> (usize, bool) {
    let lower = LOWERCASE_SCHEME_END.find_short(bytes);
    if bytes.get(lower).is_some_and(u8::is_ascii_uppercase) {
        (lower + SCHEME_END.find_short(&bytes[lower..]), true)
    } else {
        (lower, false)
    }
}

pub(super) const TAB_OR_NEWLINE: Delimiters = Delimiters::new({
    let mut table = [false; 256];
    table[b'\t' as usize] = true;
    table[b'\n' as usize] = true;
    table[b'\r' as usize] = true;
    table
});

// A URL can contain arbitrarily long runs of formatting whitespace.
#[inline(always)]
pub(super) fn trim_controls(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut start = 0;
    let end = bytes.len();
    while start < end && bytes[start] <= b' ' {
        if let Some(chunk) = bytes[start..end].first_chunk::<16>() {
            let hits = wide::u8x16::from_array(*chunk).simd_gt(b' ').to_bitmask();
            if hits != 0 {
                start += hits.trailing_zeros() as usize;
                break;
            }
            start += 16;
        } else {
            start += 1;
        }
    }
    trim_end_controls(&text[start..])
}

#[inline]
pub(super) fn trim_end_controls(text: &str) -> &str {
    let bytes = text.as_bytes();
    let mut end = bytes.len();
    while end != 0 && bytes[end - 1] <= b' ' {
        if let Some(chunk) = bytes[..end].last_chunk::<16>() {
            let hits = wide::u8x16::from_array(*chunk).simd_gt(b' ').to_bitmask() as u16;
            if hits != 0 {
                end -= hits.leading_zeros() as usize;
                break;
            }
            end -= 16;
        } else {
            end -= 1;
        }
    }
    &text[..end]
}

pub(super) fn skip_tabs_and_newlines(input: &[u8]) -> usize {
    #[cfg(target_feature = "avx512vbmi")]
    if input.len() >= 64 {
        return TAB_OR_NEWLINE.find_vector(input, |chunk| !TAB_OR_NEWLINE.mask64(chunk));
    }
    #[cfg(target_feature = "avx2")]
    if input.len() >= 32 {
        return TAB_OR_NEWLINE.find_vector(input, |chunk| u64::from(!TAB_OR_NEWLINE.mask32(chunk)));
    }
    if cfg!(any(
        target_feature = "ssse3",
        target_feature = "neon",
        target_feature = "simd128"
    )) && input.len() >= 16
    {
        return TAB_OR_NEWLINE.find_vector(input, |chunk| u64::from(!TAB_OR_NEWLINE.mask16(chunk) as u16));
    }
    input
        .iter()
        .position(|&b| !matches!(b, b'\t' | b'\n' | b'\r'))
        .unwrap_or(input.len())
}

pub(super) const OPAQUE_HOST: Delimiters = Delimiters::new({
    let mut table = PercentEncodeSet::C0Control.table();
    let mut i = 0;
    while i < 128 {
        table[i] |= super::host::is_forbidden_host_code_point(i as u8 as char);
        i += 1;
    }
    table
});
const fn authority_delimiters(special: bool, host: bool) -> Delimiters {
    let mut table = [false; 256];
    table[b'/' as usize] = true;
    table[b'?' as usize] = true;
    table[b'#' as usize] = true;
    table[b':' as usize] = host;
    table[b'@' as usize] = host;
    table[b'\\' as usize] = special;
    Delimiters::new(table)
}
// A closing bracket must occur within the host, before any credentials
// separator or the end of the authority.
pub(super) const IPV6_HOST_END: Delimiters = Delimiters::new({
    let mut table = [false; 256];
    table[b']' as usize] = true;
    table[b'@' as usize] = true;
    table[b'/' as usize] = true;
    table[b'?' as usize] = true;
    table[b'#' as usize] = true;
    table
});
pub(super) const SPECIAL_HOST_END: Delimiters = authority_delimiters(true, true);
// An opaque host can contain non-ASCII and C0 controls. Stop at
// forbidden bytes so host and port parsing will reject them before
// any percent-encoding or allocation.
pub(super) const OPAQUE_HOST_END: Delimiters = Delimiters::new({
    let mut table = [false; 256];
    let mut i = 0;
    while i < 128 {
        table[i] = super::host::is_forbidden_host_code_point(i as u8 as char);
        i += 1;
    }
    table
});
pub(super) const SPECIAL_AUTHORITY_END: Delimiters = authority_delimiters(true, false);
pub(super) const OPAQUE_AUTHORITY_END: Delimiters = authority_delimiters(false, false);
pub(super) const HOST: Delimiters = domain_delimiters(false);
pub(super) const LOWERCASE_HOST: Delimiters = domain_delimiters(true);
const NON_SPECIAL_PATH: Delimiters<true> = Delimiters::new(PercentEncodeSet::Path.table());
pub(super) const PATH: Delimiters<true> = Delimiters::new({
    let mut table = PercentEncodeSet::Path.table();
    table[b'\\' as usize] = true;
    table
});
// One lookup recognizes the end of a lowercase ASCII domain and the
// characters that might require escaping in the rest of the URL.
#[cfg(all(target_feature = "avx512vbmi", not(feature = "debug-validation-errors")))]
#[inline(always)]
pub(super) fn clean_special(bytes: &[u8], start: u32) -> Option<(usize, u32, u32)> {
    use wide::{ShuffleExt, u8x64};
    const TABLE: [[u8; 64]; 2] = {
        let mut table = [[0; 64]; 2];
        let mut i = 0;
        while i < 128 {
            let path = matches!(i as u8, b'\\') || ESCAPES.scalar[i] != 0;
            table[i >> 6][i & 63] = (LOWERCASE_HOST.scalar[i] & 128)
                | ((path as u8) << 6)
                | if PATH.scalar[i] == 1 {
                    32
                } else if matches!(i as u8, b'?' | b'#') {
                    16
                } else {
                    0
                };
            i += 1;
        }
        table
    };
    let table = TABLE.map(u8x64::from_array);
    let len = bytes.len();
    let input = if len < 32 {
        // Put both loads at the ends of the vector. Padding in the
        // middle is inert for both the host and the path.
        let parts = [
            *bytes.first_chunk::<16>().unwrap(),
            [b'a'; 16],
            [b'a'; 16],
            *bytes.last_chunk::<16>().unwrap(),
        ];
        u8x64::from_array(wide::bytemuck::cast(parts))
    } else if len < 64 {
        let halves = [*bytes.first_chunk::<32>().unwrap(), *bytes.last_chunk::<32>().unwrap()];
        u8x64::from_array(wide::bytemuck::cast(halves))
    } else {
        u8x64::from_array(*bytes.first_chunk::<64>().unwrap())
    };
    let flags = table.shuffle_wrapping(input);
    let host = (input | flags).to_bitmask();
    let slashes = input.simd_eq(b'/').to_bitmask();
    if host & host.wrapping_neg() & (slashes & !1) == 0 {
        return None;
    }
    let offset = 64usize.saturating_sub(len);
    let position = |mask: u64| mask.trailing_zeros() as usize - if mask as u32 == 0 { offset } else { 0 };
    let domain = position(host);
    let mut dirty = input | (flags + flags);
    let mut dots = (slashes << 1) & (flags & u8x64::splat(32)).simd_ne(0).to_bitmask();
    let mut any = flags;
    let mut last = input;
    if len > 64 {
        last = u8x64::from_array(*bytes.last_chunk::<64>().unwrap());
        let flags = table.shuffle_wrapping(last);
        let slashes = last.simd_eq(b'/').to_bitmask();
        dirty |= last | (flags + flags);
        dots |= (slashes << 1) & (flags & u8x64::splat(32)).simd_ne(0).to_bitmask();
        any |= flags;
    }
    if dirty.to_bitmask() | dots != 0 {
        return None;
    }
    if (any & u8x64::splat(16)).simd_ne(0).to_bitmask() == 0 {
        return Some((domain, u32::MAX, u32::MAX));
    }
    let first = |mask: u64, last: u64| {
        if mask != 0 {
            start + position(mask) as u32
        } else if last != 0 {
            start + (last.trailing_zeros() as usize + len - 64) as u32
        } else {
            u32::MAX
        }
    };
    let query = first(input.simd_eq(b'?').to_bitmask(), last.simd_eq(b'?').to_bitmask());
    let hash = first(input.simd_eq(b'#').to_bitmask(), last.simd_eq(b'#').to_bitmask());
    Some((domain, if query < hash { query } else { u32::MAX }, hash))
}

pub(super) const OPAQUE_PATH: Delimiters = Delimiters::new({
    let mut table = PercentEncodeSet::C0Control.table();
    table[b'?' as usize] = true;
    table[b'#' as usize] = true;
    table
});
pub(super) const USERINFO: Delimiters = Delimiters::new(PercentEncodeSet::Userinfo.table());
pub(super) const QUERY: Delimiters = Delimiters::new(PercentEncodeSet::SpecialQuery.table());
pub(super) const FRAGMENT: Delimiters = Delimiters::new(PercentEncodeSet::Fragment.table());

// Reserve for escapes before expanding a non-canonical path. Account for all
// three encode sets and exclude the query and fragment separators.
const ESCAPES: Delimiters = Delimiters::new({
    let mut table = PercentEncodeSet::Path.table();
    table[b'?' as usize] = false;
    table[b'#' as usize] = false;
    table[b'\'' as usize] = true;
    table
});

pub(super) fn escape_growth(bytes: &[u8]) -> usize {
    ESCAPES.growth(bytes)
}

impl Delimiters {
    #[inline]
    pub(super) fn growth(&self, bytes: &[u8]) -> usize {
        #[cfg(target_feature = "avx512vbmi")]
        if bytes.len() >= 32 {
            if bytes.len() < 64 {
                return 2 * overlapping_mask::<32, 64>(bytes, |chunk| self.mask64(chunk)).count_ones() as usize;
            }
            return 2 * self.count_vector(bytes, |chunk| self.mask64(chunk));
        }
        #[cfg(target_feature = "avx2")]
        if bytes.len() >= 16 {
            if bytes.len() < 32 {
                return 2 * overlapping_mask::<16, 32>(bytes, |chunk| u64::from(self.mask32(chunk))).count_ones()
                    as usize;
            }
            return 2 * self.count_vector(bytes, |chunk| u64::from(self.mask32(chunk)));
        }
        if cfg!(any(
            target_feature = "ssse3",
            target_feature = "neon",
            target_feature = "simd128"
        )) && bytes.len() >= 16
        {
            return 2 * self.count_vector(bytes, |chunk| u64::from(self.mask16(chunk)));
        }
        if cfg!(any(
            target_feature = "ssse3",
            target_feature = "neon",
            target_feature = "simd128"
        )) && bytes.len() >= 8
        {
            return 2 * short_mask(bytes, |chunk| self.mask16(chunk)).count_ones() as usize;
        }
        if cfg!(any(
            target_feature = "ssse3",
            target_feature = "neon",
            target_feature = "simd128"
        )) && bytes.len() >= 4
        {
            return 2 * quarter_mask(bytes, |chunk| self.mask16(chunk)).count_ones() as usize;
        }
        2 * bytes
            .iter()
            .map(|&b| usize::from(self.scalar[b as usize] != 0))
            .sum::<usize>()
    }
}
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
    pub(super) fn contains(&self, byte: u8) -> bool {
        self.scalar[usize::from(byte)] != 0
    }

    #[inline(always)]
    pub(super) fn find_scalar(&self, bytes: &[u8]) -> usize {
        bytes.iter().position(|&b| self.contains(b)).unwrap_or(bytes.len())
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
    fn count_vector<const N: usize>(&self, bytes: &[u8], mask: impl Fn(&[u8; N]) -> u64) -> usize {
        let (blocks, tail) = bytes.as_chunks::<N>();
        let mut count = 0;
        for block in blocks {
            count += mask(block).count_ones() as usize;
        }
        if !tail.is_empty() {
            // Ignore lanes already counted in the last full block.
            count += (mask(bytes.last_chunk::<N>().unwrap()) >> (N - tail.len())).count_ones() as usize;
        }
        count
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
            &SCHEME_END,
            &IPV6_HOST_END,
            &SPECIAL_HOST_END,
            &OPAQUE_HOST_END,
            &SPECIAL_AUTHORITY_END,
            &OPAQUE_AUTHORITY_END,
            &TAB_OR_NEWLINE,
            &USERINFO,
            &OPAQUE_HOST,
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
    fn escape_count_ignores_overlapping_lanes() {
        let bytes: Vec<_> = (0..=255).cycle().take(512).collect();
        for start in 0..256 {
            for length in [
                0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64, 65, 95, 127, 128, 129, 256,
            ] {
                let input = &bytes[start..start + length];
                let expected = input.iter().filter(|&&b| ESCAPES.scalar[b as usize] != 0).count();
                assert_eq!(escape_growth(input), 2 * expected, "{start} {length}");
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
    fn whitespace_runs_at_vector_boundaries() {
        for n in 0..=160 {
            let run = "\r\n\t".repeat(n);
            let text = format!("{run} é{run}x \0{run}");
            assert_eq!(trim_controls(&text), format!("é{run}x"));
            assert_eq!(skip_tabs_and_newlines(text.as_bytes()), run.len());
            assert_eq!(skip_tabs_and_newlines(run.as_bytes()), run.len());
            assert_eq!(trim_controls(&run), "");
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
