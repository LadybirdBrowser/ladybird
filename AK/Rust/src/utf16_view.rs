/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A borrowed string of code units, as `AK::Utf16View` is in C++.

use core::hash::{Hash, Hasher};

use crate::{Utf16FlyString, Utf16String, Utf16StringUnits};

/// A borrowed string of code units, in either of the two forms `AK::Utf16String` stores them in: one byte per code
/// unit, all of them below U+0100, or UTF-16.
#[derive(Clone, Copy, Debug)]
pub enum Utf16View<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

// Compare complete blocks and branch only once per block so LLVM can use SIMD.
// Return the start of the first matching block. Search and ordering can then
// inspect its individual lanes, while equality is already decided.
#[inline(always)]
pub(super) fn find_matching_block<T: Copy, U: Copy, const REVERSE: bool, const N: usize>(
    heads: &[T],
    tails: &[U],
    matches: impl Fn(T, U) -> bool,
) -> Option<usize> {
    let remainder = heads.len() % N;
    let start = if REVERSE { remainder } else { 0 };
    let left = heads[start..].as_chunks::<N>().0;
    let right = tails[start..].as_chunks::<N>().0;
    #[inline(always)]
    fn any<T: Copy, U: Copy, const N: usize>(left: &[T; N], right: &[U; N], matches: &impl Fn(T, U) -> bool) -> bool {
        #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
        if N.is_multiple_of(16) {
            use core::arch::aarch64::*;

            // Keep the comparisons in vector registers until we know
            // whether the block has any matches. Reducing bools directly
            // can make LLVM extract a separate bit mask for each vector.
            let mut lanes = [0u8; N];
            for i in 0..N {
                lanes[i] = 0u8.wrapping_sub(u8::from(matches(left[i], right[i])));
            }
            // SAFETY: NEON is enabled and each chunk contains a full vector.
            unsafe {
                let mut combined = vdupq_n_u8(0);
                for chunk in lanes.as_chunks::<16>().0 {
                    combined = vorrq_u8(combined, vld1q_u8(chunk.as_ptr()));
                }
                return vmaxvq_u8(combined) != 0;
            }
        }

        let mut matched = false;
        for lane in 0..N {
            matched |= matches(left[lane], right[lane]);
        }
        matched
    }
    let mut blocks = left.iter().zip(right);
    let at = if REVERSE {
        blocks.rposition(|(a, b)| any(a, b, &matches))
    } else {
        blocks.position(|(a, b)| any(a, b, &matches))
    };
    if let Some(at) = at {
        return Some(start + at * N);
    }
    if remainder == 0 {
        return None;
    }
    // Overlap the last block with one we already know has no matches.
    let at = if REVERSE { 0 } else { heads.len() - N };
    any(
        heads[at..].first_chunk::<N>().unwrap(),
        tails[at..].first_chunk::<N>().unwrap(),
        &matches,
    )
    .then_some(at)
}

#[inline]
pub(super) fn differing_block<T: Copy, U: Copy>(
    left: &[T],
    right: &[U],
    equal: impl Fn(T, U) -> bool,
) -> Option<usize> {
    match left.len() {
        0..8 => left.iter().zip(right).position(|(&a, &b)| !equal(a, b)),
        8..32 => find_matching_block::<_, _, false, 8>(left, right, |a, b| !equal(a, b)),
        _ => find_matching_block::<_, _, false, 32>(left, right, |a, b| !equal(a, b)),
    }
}

#[inline]
fn all_equal<T: Copy, U: Copy>(left: &[T], right: &[U], equal: impl Fn(T, U) -> bool) -> bool {
    left.len() == right.len() && differing_block(left, right, equal).is_none()
}

pub(super) fn mixed_equal(bytes: &[u8], units: &[u16]) -> bool {
    all_equal(bytes, units, |a, b| u16::from(a) == b)
}

#[inline]
fn compare_units<T: Copy + Into<u16>>(left: &[T], right: &[u16]) -> core::cmp::Ordering {
    let length = left.len().min(right.len());
    if length < 8 {
        if let Some(at) = left.iter().zip(right).position(|(&x, &y)| x.into() != y) {
            return left[at].into().cmp(&right[at]);
        }
        return left.len().cmp(&right.len());
    }
    // Each 16-bit lane is all ones for a difference and zero otherwise.
    // The first set bit identifies the first differing code unit.
    #[inline(always)]
    fn mask<T: Copy + Into<u16>>(a: &[T; 8], b: &[u16; 8]) -> (u64, usize) {
        let mut lanes = [0u16; 8];
        for i in 0..8 {
            lanes[i] = 0u16.wrapping_sub(u16::from(a[i].into() != b[i]));
        }

        #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
        {
            use core::arch::aarch64::*;
            // SAFETY: NEON is enabled and there are eight lanes. Keep
            // one byte per comparison for the trailing zero count.
            unsafe {
                let bytes = vmovn_u16(vld1q_u16(lanes.as_ptr()));
                (vget_lane_u64::<0>(vreinterpret_u64_u8(bytes)), 8)
            }
        }
        #[cfg(not(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")))]
        {
            let bytes = crate::utf16_copy::native_bytes(&lanes).as_flattened();
            (crate::utf16_search::matching_lanes::<16>(bytes.try_into().unwrap()), 2)
        }
    }

    let mut at = 0;
    let (mut bits, bits_per_unit) = mask(left.first_chunk().unwrap(), right.first_chunk().unwrap());
    if bits == 0 {
        // For long prefixes keep the vector reductions in the loop
        // and only extract masks in the first block that differs.
        if length >= 32 {
            let Some(offset) =
                find_matching_block::<_, _, false, 32>(&left[..length], &right[..length], |a, b| a.into() != b)
            else {
                return left.len().cmp(&right.len());
            };
            at = offset;
        } else {
            at = 8;
        }
        while at < length {
            at = at.min(length - 8);
            bits = mask(left[at..].first_chunk().unwrap(), right[at..].first_chunk().unwrap()).0;
            if bits != 0 {
                break;
            }
            at += 8;
        }
    }
    if bits == 0 {
        return left.len().cmp(&right.len());
    }
    at += bits.trailing_zeros() as usize / bits_per_unit;
    left[at].into().cmp(&right[at])
}

// The first slice must contain u8 or u16. In particular, both types
// have no padding, and we can read all their bits as an integer.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512bw,avx512vl")]
unsafe fn compare_avx512<T: Copy + Into<u16>>(left: &[T], right: &[u16]) -> core::cmp::Ordering {
    use core::arch::x86_64::*;
    let length = left.len().min(right.len());
    // SAFETY: For shorter inputs, only enable lanes that are present
    // on both sides. All other calls compare 32 units within each slice.
    let mask = |at: usize, lanes: u32| unsafe {
        let a = if size_of::<T>() == 1 {
            _mm512_cvtepu8_epi16(_mm256_maskz_loadu_epi8(lanes, left.as_ptr().add(at).cast()))
        } else {
            _mm512_maskz_loadu_epi16(lanes, left.as_ptr().add(at).cast())
        };
        let b = _mm512_maskz_loadu_epi16(lanes, right.as_ptr().add(at).cast());
        _mm512_cmpneq_epi16_mask(a, b)
    };
    let mut at = 0;
    let mut bits;
    if length < 32 {
        bits = mask(0, (1u32 << length) - 1);
    } else {
        bits = mask(0, u32::MAX);
        if bits == 0 {
            // Most comparisons are decided in the first few units.
            // For a long common prefix, only branch every 128 units.
            at = 32;
            while length - at >= 128 {
                let first = mask(at, u32::MAX);
                let second = mask(at + 32, u32::MAX);
                let third = mask(at + 64, u32::MAX);
                let fourth = mask(at + 96, u32::MAX);
                if (first | second | third | fourth) != 0 {
                    break;
                }
                at += 128;
            }
            while at < length {
                at = at.min(length - 32);
                bits = mask(at, u32::MAX);
                if bits != 0 {
                    break;
                }
                at += 32;
            }
        }
    }
    if bits == 0 {
        return left.len().cmp(&right.len());
    }
    at += bits.trailing_zeros() as usize;
    left[at].into().cmp(&right[at])
}

#[inline(always)]
fn compare_with_utf16(left: Utf16View<'_>, right: &[u16]) -> core::cmp::Ordering {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vl") {
        // SAFETY: Both AVX-512BW and VL are available and the first input
        // is either a slice of u8 or a slice of u16.
        return unsafe {
            match left {
                Utf16View::Latin1(bytes) => compare_avx512(bytes, right),
                Utf16View::Utf16(units) => compare_avx512(units, right),
            }
        };
    }
    match left {
        Utf16View::Latin1(bytes) => compare_units(bytes, right),
        Utf16View::Utf16(units) => compare_units(units, right),
    }
}

impl Ord for Utf16View<'_> {
    #[inline(always)]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        match (*self, *other) {
            (Self::Latin1(a), Self::Latin1(b)) => a.cmp(b),
            (a, Self::Utf16(b)) => compare_with_utf16(a, b),
            (Self::Utf16(a), b) => compare_with_utf16(b, a).reverse(),
        }
    }
}

impl PartialOrd for Utf16View<'_> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for Utf16View<'_> {}

impl PartialEq for Utf16View<'_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Latin1(a), Self::Latin1(b)) => a == b,
            (Self::Utf16(a), Self::Utf16(b)) => a == b,
            (Self::Latin1(narrow), Self::Utf16(wide)) | (Self::Utf16(wide), Self::Latin1(narrow)) => {
                mixed_equal(narrow, wide)
            }
        }
    }
}

impl PartialEq<str> for Utf16View<'_> {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        // Every non-ASCII scalar occupies more bytes in UTF-8 than code units in UTF-16.
        if self.len() > other.len() {
            return false;
        }
        match *self {
            Self::Latin1(bytes) if bytes.len() == other.len() => bytes == other.as_bytes() && crate::is_ascii(bytes),
            Self::Latin1(_) if other.len() >= 12 => non_ascii_matches(*self, other),
            Self::Latin1(bytes) => latin1_equals_utf8(bytes, other),
            Self::Utf16(units) if units.len() == other.len() => {
                crate::is_ascii(other.as_bytes()) && mixed_equal(other.as_bytes(), units)
            }
            Self::Utf16(_) if other.len() >= 20 => non_ascii_matches(*self, other),
            Self::Utf16(units) => utf16_equals_utf8(units, other),
        }
    }
}

#[inline]
fn non_ascii_matches(view: Utf16View<'_>, s: &str) -> bool {
    if view.is_empty() {
        return false;
    }
    let c = u32::from(s.chars().next().unwrap());
    if c <= 0xffff {
        if view.unit(0) != c as u16 {
            return false;
        }
    } else {
        let (high, low) = crate::unicode_utils::encode_utf16_surrogate_pair(c);
        if view.len() < 2 || high != view.unit(0) || low != view.unit(1) {
            return false;
        }
    }
    crate::utf16_utf8::decode::equal_utf8(view, s)
}

fn latin1_equals_utf8(bytes: &[u8], text: &str) -> bool {
    if text.len() > bytes.len() * 2 {
        return false;
    }
    let mut at = 0;
    for c in text.chars() {
        if at == bytes.len() || u32::from(bytes[at]) != u32::from(c) {
            return false;
        }
        at += 1;
    }
    at == bytes.len()
}

fn utf16_equals_utf8(units: &[u16], string: &str) -> bool {
    let mut at = 0;
    for character in string.chars() {
        let scalar = u32::from(character);
        if scalar <= 0xffff {
            if units.get(at) != Some(&(scalar as u16)) {
                return false;
            }
        } else {
            let (high, low) = crate::unicode_utils::encode_utf16_surrogate_pair(scalar);
            if units.get(at..at + 2) != Some(&[high, low]) {
                return false;
            }
            at += 1;
        }
        at += 1;
    }
    at == units.len()
}

impl PartialEq<&str> for Utf16View<'_> {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl<'a> From<Utf16StringUnits<'a>> for Utf16View<'a> {
    #[inline]
    fn from(units: Utf16StringUnits<'a>) -> Self {
        match units {
            Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => Self::Latin1(units),
            Utf16StringUnits::Utf16(units) => Self::Utf16(units),
        }
    }
}

impl From<Utf16View<'_>> for Utf16String {
    fn from(view: Utf16View<'_>) -> Self {
        match view {
            Utf16View::Latin1(units) => Self::from_latin1(units),
            Utf16View::Utf16(units) => Self::from_utf16(units),
        }
    }
}

impl From<Utf16View<'_>> for Utf16FlyString {
    #[inline]
    fn from(view: Utf16View<'_>) -> Self {
        match view {
            Utf16View::Latin1(units) => Self::from_latin1(units),
            Utf16View::Utf16(units) => Self::from_utf16(units),
        }
    }
}

#[inline]
fn matching_unit_block<T: Copy>(units: &[T], predicate: impl Fn(T) -> bool) -> Option<usize> {
    match units.len() {
        0..8 => units.iter().copied().position(predicate),
        8..32 => find_matching_block::<_, _, false, 8>(units, units, |unit, _| predicate(unit)),
        32..128 => find_matching_block::<_, _, false, 32>(units, units, |unit, _| predicate(unit)),
        _ => find_matching_block::<_, _, false, 128>(units, units, |unit, _| predicate(unit)),
    }
}

#[inline]
pub(super) fn any_unit<T: Copy>(units: &[T], predicate: impl Fn(T) -> bool) -> bool {
    matching_unit_block(units, predicate).is_some()
}

impl<'a> Utf16View<'a> {
    /// The start of the first block containing a match, or None if there
    /// are no matches. Every unit before that offset failed the predicate.
    /// Testing whole blocks allows vectorization and can test a unit twice.
    #[inline]
    pub fn first_matching_code_unit_block(self, predicate: impl Fn(u16) -> bool) -> Option<usize> {
        match self {
            Self::Latin1(units) => matching_unit_block(units, |unit| predicate(u16::from(unit))),
            Self::Utf16(units) => matching_unit_block(units, predicate),
        }
    }

    /// The predicate can run after a matching unit.
    #[inline]
    pub fn contains_matching_code_unit(self, predicate: impl Fn(u16) -> bool) -> bool {
        self.first_matching_code_unit_block(predicate).is_some()
    }

    /// Whether a one-byte representation can hold all the code units in the view.
    #[inline]
    pub fn fits_in_latin1(self) -> bool {
        match self {
            Self::Latin1(_) => true,
            Self::Utf16(units) => crate::StorageKind::for_utf16(units) != crate::StorageKind::Utf16,
        }
    }

    #[inline]
    pub fn is_ascii(self) -> bool {
        match self {
            Self::Latin1(bytes) => crate::is_ascii(bytes),
            Self::Utf16(units) => !any_unit(units, |unit| unit > 0x7f),
        }
    }

    /// Borrow the storage as Latin-1 bytes or native-endian UTF-16 bytes.
    #[inline]
    pub fn as_storage_bytes(self) -> &'a [u8] {
        match self {
            Self::Latin1(bytes) => bytes,
            Self::Utf16(units) => crate::utf16_copy::native_bytes(units).as_flattened(),
        }
    }

    /// Append the entire view if it contains only ASCII. Otherwise leave
    /// the destination untouched.
    #[inline]
    pub fn try_append_ascii_to(self, output: &mut String) -> bool {
        match self {
            Self::Latin1(bytes) => {
                if !crate::is_ascii(bytes) {
                    return false;
                }
                // SAFETY: ASCII is valid UTF-8.
                output.push_str(unsafe { core::str::from_utf8_unchecked(bytes) });
            }
            Self::Utf16([unit]) => {
                if *unit > 0x7f {
                    return false;
                }
                output.push(char::from(*unit as u8));
            }
            Self::Utf16(units) => {
                if crate::StorageKind::for_utf16(units) != crate::StorageKind::Ascii {
                    return false;
                }
                output.reserve(units.len());
                // SAFETY: The conversion writes exactly one ASCII byte
                // per unit into reserved space and preserves UTF-8.
                unsafe {
                    let bytes = output.as_mut_vec();
                    let written = crate::convert_utf16_to_latin1(units, bytes.spare_capacity_mut());
                    bytes.set_len(bytes.len() + written);
                }
            }
        }
        true
    }

    /// Borrows a range of code units in the same storage width.
    #[inline]
    pub fn slice(self, range: core::ops::Range<usize>) -> Self {
        match self {
            Self::Latin1(units) => Self::Latin1(&units[range]),
            Self::Utf16(units) => Self::Utf16(&units[range]),
        }
    }

    #[inline]
    pub(super) const fn unit(self, index: usize) -> u16 {
        match self {
            Self::Latin1(units) => units[index] as u16,
            Self::Utf16(units) => units[index],
        }
    }

    /// AK::string_hash over the code units in either width.
    pub const fn string_hash(self) -> u32 {
        let mut hash = 0u32;
        let mut index = 0;
        while index < self.len() {
            hash = hash_unit(hash, self.unit(index));
            index += 1;
        }
        finish_hash(hash)
    }

    pub fn code_units(self) -> impl Iterator<Item = u16> + 'a {
        let (narrow, wide): (&[u8], &[u16]) = match self {
            Self::Latin1(code_units) => (code_units, &[]),
            Self::Utf16(code_units) => (&[], code_units),
        };
        narrow.iter().copied().map(u16::from).chain(wide.iter().copied())
    }

    #[inline]
    pub fn contains_ascii_uppercase(self) -> bool {
        self.contains_ascii_letters::<b'A'>()
    }

    #[inline]
    pub(super) fn contains_ascii_letters<const FIRST: u8>(self) -> bool {
        match self {
            Self::Latin1(bytes) => any_unit(bytes, |byte| byte.wrapping_sub(FIRST) < 26),
            Self::Utf16(units) => any_unit(units, |unit| unit.wrapping_sub(u16::from(FIRST)) < 26),
        }
    }

    /// The code units as ASCII bytes, if that is all they are.
    pub fn as_ascii(self) -> Option<&'a [u8]> {
        match self {
            Self::Latin1(code_units) if crate::is_ascii(code_units) => Some(code_units),
            _ => None,
        }
    }

    #[inline]
    pub fn eq_ignore_ascii_case(self, other: &str) -> bool {
        debug_assert!(other.is_ascii());
        self.equals_ignoring_ascii_case(Utf16View::Latin1(other.as_bytes()))
    }

    #[inline]
    pub fn equals_ignoring_ascii_case(self, other: Utf16View<'_>) -> bool {
        // Opposite cases differ only in bit 5. Check the folded range as well
        // so punctuation and non-ASCII characters only match themselves.
        #[inline]
        fn equal(a: u16, b: u16) -> bool {
            (a == b) | ((a ^ b == 0x20) & ((a | 0x20).wrapping_sub(u16::from(b'a')) < 26))
        }

        match (self, other) {
            (Utf16View::Latin1(a), Utf16View::Latin1(b)) => all_equal(a, b, |a, b| {
                (a == b) | ((a ^ b == 0x20) & ((a | 0x20).wrapping_sub(b'a') < 26))
            }),
            (Utf16View::Utf16(a), Utf16View::Utf16(b)) => all_equal(a, b, equal),
            (Utf16View::Latin1(narrow), Utf16View::Utf16(wide))
            | (Utf16View::Utf16(wide), Utf16View::Latin1(narrow)) => {
                all_equal(narrow, wide, |a, b| equal(u16::from(a), b))
            }
        }
    }

    #[inline]
    pub fn starts_with(self, prefix: Utf16View<'_>) -> bool {
        self.len() >= prefix.len() && self.slice(0..prefix.len()) == prefix
    }

    /// Whether this starts with `prefix`, which must be ASCII, in any mix of ASCII upper and lower case.
    pub fn starts_with_ignore_ascii_case(self, prefix: &str) -> bool {
        self.len() >= prefix.len() && self.slice(0..prefix.len()).eq_ignore_ascii_case(prefix)
    }

    #[inline]
    pub const fn len(&self) -> usize {
        match self {
            Self::Latin1(code_units) => code_units.len(),
            Self::Utf16(code_units) => code_units.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Count code points, treating each unpaired surrogate as one code point.
    #[inline]
    pub fn length_in_code_points(self) -> usize {
        match self {
            Self::Latin1(bytes) => bytes.len(),
            Self::Utf16(units) => units.len() - crate::utf16_utf8::count_surrogate_pairs(units),
        }
    }

    #[inline]
    pub fn to_utf16(&self) -> Vec<u16> {
        let mut code_units = Vec::with_capacity(self.len());
        self.append_to(&mut code_units);
        code_units
    }

    #[inline]
    pub fn append_to(&self, output: &mut Vec<u16>) {
        match self {
            Self::Latin1(code_units) => {
                output.reserve(code_units.len());
                let written = crate::convert_latin1_to_utf16(code_units, output.spare_capacity_mut());
                // SAFETY: The conversion initialized exactly the reported
                // number of units at the start of the spare capacity.
                unsafe { output.set_len(output.len() + written) };
            }
            Self::Utf16(code_units) => output.extend_from_slice(code_units),
        }
    }
}

#[inline(always)]
const fn hash_unit(hash: u32, unit: u16) -> u32 {
    let hash = hash.wrapping_add(unit as u32);
    let hash = hash.wrapping_add(hash << 10);
    hash ^ (hash >> 6)
}

#[inline(always)]
const fn finish_hash(hash: u32) -> u32 {
    let hash = hash.wrapping_add(hash << 3);
    let hash = hash ^ (hash >> 11);
    hash.wrapping_add(hash << 15)
}

// Hash equal views with exactly the same sequence of writes, even when
// only one view is stored as UTF-16. The low two bits of the first word
// distinguish the four encodings. Each one includes the full length, so
// the input to the hasher is prefix-free.
const HASH_BLOCK_SIZE: usize = 256;

#[inline]
pub(super) fn hash_inline(raw: usize) -> u32 {
    // Zero padding and the tag are excluded by the length bound.
    #[inline(always)]
    fn hash<const WIDTH: usize>(raw: usize) -> u32 {
        let length = crate::short_length(raw);
        let mut hash = 0;
        for index in 1..usize::BITS as usize / WIDTH {
            if index > length {
                break;
            }
            let shift = if cfg!(target_endian = "little") {
                WIDTH * index
            } else {
                usize::BITS as usize - WIDTH * index
            };
            let unit = (raw >> shift) & ((1 << WIDTH) - 1);
            hash = hash_unit(hash, unit as u16);
        }
        finish_hash(hash)
    }
    if raw & crate::SHORT_UTF16_FLAG == 0 {
        hash::<8>(raw)
    } else {
        hash::<16>(raw)
    }
}

impl Hash for Utf16View<'_> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        // For shorter values, widening as we go is cheaper than scanning
        // for the narrowest encoding before we can start hashing.
        if self.len() >= 384 {
            hash_long(*self, state);
            return;
        }
        match *self {
            Self::Latin1(bytes) => hash_code_units(bytes, state, widen),
            Self::Utf16(units) => hash_code_units(units, state, |u| *u),
        }
    }
}

// For long strings, feed Latin-1 directly to the hasher. Pay for a width
// check only on UTF-16. If all the units fit in Latin-1, narrow in fixed
// blocks to bound stack usage and match the original write boundaries.
fn hash_long(view: Utf16View<'_>, state: &mut impl Hasher) {
    let length = (view.len() as u128) << 2;
    match view {
        Utf16View::Latin1(bytes) => {
            state.write_u128(length | 2);
            for chunk in bytes.chunks(HASH_BLOCK_SIZE) {
                state.write(chunk);
            }
        }
        Utf16View::Utf16(units) => {
            if crate::StorageKind::for_utf16(units) == crate::StorageKind::Utf16 {
                state.write_u128(length | 3);
                u16::hash_slice(units, state);
                return;
            }
            state.write_u128(length | 2);
            let (blocks, tail) = units.as_chunks::<HASH_BLOCK_SIZE>();
            for block in blocks {
                state.write(&block.map(|unit| unit as u8));
            }
            if !tail.is_empty() {
                // Narrow another full block, then skip the overlap.
                let bytes = units.last_chunk::<HASH_BLOCK_SIZE>().unwrap().map(|unit| unit as u8);
                state.write(&bytes[HASH_BLOCK_SIZE - tail.len()..]);
            }
        }
    }
}

// The inline tag already encodes the length in the low byte.
#[cfg(target_endian = "little")]
#[inline]
pub(super) fn hash_short_bytes(raw: usize, state: &mut impl Hasher) {
    state.write_u128(packed(widen(&(raw as u64).to_le_bytes())));
}

#[inline(always)]
fn widen(bytes: &[u8; 8]) -> [u16; 8] {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;
        // SAFETY: Each input holds exactly eight bytes and unpacking with
        // zeroes yields eight zero-extended code units. x86-64 has SSE2.
        unsafe {
            let bytes = _mm_loadl_epi64(bytes.as_ptr().cast());
            core::mem::transmute::<__m128i, [u16; 8]>(_mm_unpacklo_epi8(bytes, _mm_setzero_si128()))
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        bytes.map(u16::from)
    }
}

#[inline(always)]
fn packed(units: [u16; 8]) -> u128 {
    let bytes = units.map(u16::to_le_bytes);
    u128::from_le_bytes(*bytes.as_flattened().first_chunk().unwrap())
}

fn hash_code_units<T: Copy + Into<u16>, H: Hasher>(units: &[T], state: &mut H, expand: impl Fn(&[T; 8]) -> [u16; 8]) {
    let Some(last) = units.last_chunk::<8>() else {
        let mut word = 0u128;
        for &unit in units.iter().rev() {
            word = (word << 16) | u128::from(unit.into());
        }
        state.write_u128(
            (word << 16)
                | ((units.len() as u128) << crate::SHORT_STRING_LENGTH_SHIFT)
                | crate::SHORT_STRING_FLAG as u128,
        );
        return;
    };
    // Include the last seven code units with the length. They may overlap
    // earlier blocks, but this saves a variable-length tail on every string.
    let length = units.len();
    let tail = packed(expand(last)) & !0xffff;
    state.write_u128(tail | ((length as u128) << 2));
    for chunk in units.as_chunks::<8>().0 {
        u16::hash_slice(&expand(chunk), state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_units(input: &str) -> Vec<u16> {
        input.encode_utf16().collect()
    }

    #[test]
    fn appending_ascii_leaves_the_output_intact_on_failure() {
        for length in 0..=133 {
            let bytes: Vec<_> = (0..=127u8).cycle().take(length).collect();
            let units: Vec<_> = bytes.iter().copied().map(u16::from).collect();
            for view in [Utf16View::Latin1(&bytes), Utf16View::Utf16(&units)] {
                let mut output = String::from("π");
                assert!(view.try_append_ascii_to(&mut output));
                assert_eq!(&output.as_bytes()["π".len()..], bytes);
            }
            for special in [0x80, 0xff, 0x100, 0xd800] {
                let mut units = units.clone();
                units.insert(length / 2, special);
                let mut output = String::from("π");
                assert!(!Utf16View::Utf16(&units).try_append_ascii_to(&mut output));
                if special <= 0xff {
                    let mut bytes = bytes.clone();
                    bytes.insert(length / 2, special as u8);
                    assert!(!Utf16View::Latin1(&bytes).try_append_ascii_to(&mut output));
                }
                assert_eq!(output, "π");
            }
        }
    }

    // Record individual writes, as hashers may treat identical bytes split
    // over a different number of calls differently.
    fn hash_input(value: impl Hash) -> Vec<Vec<u8>> {
        struct Recorder(Vec<Vec<u8>>);
        impl Hasher for Recorder {
            fn write(&mut self, bytes: &[u8]) {
                self.0.push(bytes.to_vec());
            }

            fn finish(&self) -> u64 {
                unreachable!()
            }
        }
        let mut state = Recorder(Vec::new());
        value.hash(&mut state);
        state.0
    }

    #[test]
    fn hashing_is_independent_of_storage_width_and_includes_the_length() {
        let bytes: Vec<_> = (0..520).map(|i| (i * 13) as u8).collect();
        let units: Vec<_> = bytes.iter().copied().map(u16::from).collect();
        let mut prefixes = std::collections::HashSet::new();
        for length in 0..=bytes.len() {
            let input = hash_input(Utf16View::Latin1(&bytes[..length]));
            assert_eq!(input, hash_input(Utf16View::Utf16(&units[..length])));
            #[cfg(ladybird_links_ak)]
            assert_eq!(input, hash_input(Utf16String::from_utf16(&units[..length])));
            let zeroes = hash_input(Utf16View::Latin1(&[0; 520][..length]));
            assert!(prefixes.insert(zeroes[0].clone()));
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn inline_width_flags_do_not_affect_hash_input() {
        for input in [&[0xe9; 7][..], &[0x100], &[0x100, 0x41], &[0xd83d, 0xde00, 0]] {
            let string = Utf16String::from_utf16(input);
            assert_eq!(hash_input(string), hash_input(Utf16View::Utf16(input)));
        }
    }

    #[test]
    fn hashing_covers_every_code_unit() {
        for length in [1, 7, 8, 9, 15, 16, 23, 383, 384, 385, 511, 512, 519] {
            let mut units = vec![0; length];
            let zeroes = hash_input(Utf16View::Utf16(&units));
            for index in 0..length {
                for unit in [0xff, 0xd800] {
                    units[index] = unit;
                    assert_ne!(hash_input(Utf16View::Utf16(&units)), zeroes);
                }
                units[index] = 0;
            }
        }
    }

    #[test]
    fn views_compare_by_code_unit_whatever_form_they_are_in() {
        let wide = code_units("caf\u{e9}");
        let narrow = Utf16View::Latin1(b"caf\xe9");
        let wide = Utf16View::Utf16(&wide);
        assert_eq!(narrow, wide);
        assert_eq!(narrow, "caf\u{e9}");
        assert_ne!(narrow, "cafe");
        assert_ne!(wide, "caf");
        assert_eq!(wide.to_utf16(), code_units("caf\u{e9}"));
        assert_eq!(narrow.len(), 4);
    }

    #[test]
    fn views_compare_with_ascii_in_any_case() {
        assert!(Utf16View::Latin1(b"Text/HTML").eq_ignore_ascii_case("text/html"));
        assert!(!Utf16View::Latin1(b"Text/HTML5").eq_ignore_ascii_case("text/html"));
        assert!(Utf16View::Utf16(&code_units("-//W3C//dtd html")).starts_with_ignore_ascii_case("-//w3c//DTD"));
        assert!(!Utf16View::Latin1(b"-//W3").starts_with_ignore_ascii_case("-//w3c//DTD"));
        assert!(!Utf16View::Utf16(&code_units("\u{212a}")).eq_ignore_ascii_case("k"));
    }

    #[test]
    fn compare_code_units_at_every_lane_and_tail() {
        let bytes = [b'B'; 193];
        let reference = [u16::from(b'B'); 193];
        let mut wide = reference;
        for length in 0..=bytes.len() {
            let narrow = Utf16View::Latin1(&bytes[..length]);
            let original = Utf16View::Utf16(&reference[..length]);
            let units = &mut wide[..length];
            assert_eq!(narrow, Utf16View::Utf16(units));
            assert_eq!(narrow.cmp(&Utf16View::Utf16(units)), core::cmp::Ordering::Equal);
            for index in 0..length {
                for unit in [0, 65, 98, 0x142, 0xd800, 0xffff] {
                    units[index] = unit;
                    let other = Utf16View::Utf16(units);
                    assert_ne!(other, narrow);
                    let order = unit.cmp(&u16::from(b'B'));
                    assert_eq!(other.cmp(&narrow), order);
                    assert_eq!(other.cmp(&original), order);
                    assert_eq!(narrow.cmp(&other), order.reverse());
                    assert_eq!(narrow.equals_ignoring_ascii_case(other), unit == u16::from(b'b'));
                    units[index] = u16::from(b'B');
                }
            }
        }
        assert!(Utf16View::Latin1(b"ab") < Utf16View::Utf16(&[97, 98, 0]));
        assert!(Utf16View::Utf16(&[0xff]) < Utf16View::Utf16(&[0x100]));
    }

    #[test]
    fn code_unit_predicates_on_both_widths() {
        for length in [0, 1, 7, 8, 15, 16, 31, 32, 127, 128, 129, 256, 511] {
            let mut narrow = vec![b'a'; length];
            let mut wide = vec![0x4e2d; length];
            for index in 0..=length {
                let found = index != length;
                if found {
                    narrow[index] = 0xff;
                    wide[index] = 0x0388;
                }
                assert_eq!(
                    Utf16View::Latin1(&narrow).contains_matching_code_unit(|unit| unit == 0xff),
                    found
                );
                assert_eq!(
                    Utf16View::Utf16(&wide).contains_matching_code_unit(|unit| (0x370..=0x3ff).contains(&unit)),
                    found
                );
                let offset = Utf16View::Utf16(&wide).first_matching_code_unit_block(|unit| unit == 0x0388);
                assert_eq!(offset.is_some(), found);
                if let Some(offset) = offset {
                    assert!(offset <= index && index - offset < 128);
                }
                if found {
                    narrow[index] = b'a';
                    wide[index] = 0x4e2d;
                }
            }
        }
    }

    #[test]
    fn ascii_case_comparisons_only_fold_letters() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                let expected = a.eq_ignore_ascii_case(&b);
                let wide = [u16::from(a); 32];
                let narrow = [b; 32];
                assert_eq!(
                    Utf16View::Utf16(&wide).equals_ignoring_ascii_case(Utf16View::Latin1(&narrow)),
                    expected
                );
                assert_eq!(
                    Utf16View::Latin1(&[a; 32]).equals_ignoring_ascii_case(Utf16View::Latin1(&narrow)),
                    expected
                );
            }
        }
    }

    #[test]
    fn utf8_byte_length_is_not_a_utf16_length() {
        assert_ne!(Utf16View::Latin1("é".as_bytes()), "é");
        assert_ne!(Utf16View::Utf16(&[0xc3, 0xa9]), "é");
        assert_ne!(Utf16View::Utf16(&[0xd800]), "�");
        assert_ne!(Utf16View::Utf16(&[0xd800]), "𐀀");
        for text in ["", "abc", "é\0ÿ", "Hello, 世界", "😀🦀🔥", "a𐀀💡b"] {
            let units = code_units(text);
            assert_eq!(Utf16View::Utf16(&units), text);
            if !units.is_empty() {
                assert_ne!(Utf16View::Utf16(&units[1..]), text);
            }
        }
    }

    #[test]
    fn only_one_byte_ascii_views_are_ascii_bytes() {
        assert_eq!(Utf16View::Latin1(b"div").as_ascii(), Some(b"div" as &[u8]));
        assert_eq!(Utf16View::Latin1(b"d\xefv").as_ascii(), None);
        assert_eq!(Utf16View::Utf16(&code_units("div")).as_ascii(), None);
    }
}
