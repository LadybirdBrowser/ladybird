/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A borrowed string of code units, as `AK::Utf16View` is in C++.

use core::hash::{Hash, Hasher};

use crate::{Utf16String, Utf16StringUnits};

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
fn compare_units<T: Copy + Into<u16>, U: Copy + Into<u16>>(left: &[T], right: &[U]) -> core::cmp::Ordering {
    let length = left.len().min(right.len());
    let Some(offset) = differing_block(&left[..length], &right[..length], |a, b| a.into() == b.into()) else {
        return left.len().cmp(&right.len());
    };
    left[offset..]
        .iter()
        .copied()
        .map(Into::into)
        .cmp(right[offset..].iter().copied().map(Into::into))
}

impl Ord for Utf16View<'_> {
    #[inline]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        match (*self, *other) {
            (Self::Latin1(a), Self::Latin1(b)) => a.cmp(b),
            (Self::Utf16(a), Self::Utf16(b)) => compare_units(a, b),
            (Self::Latin1(a), Self::Utf16(b)) => compare_units(a, b),
            (Self::Utf16(a), Self::Latin1(b)) => compare_units(b, a).reverse(),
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
            Self::Latin1(bytes) if bytes.len() == other.len() => bytes == other.as_bytes() && other.is_ascii(),
            Self::Latin1(bytes) => bytes.iter().copied().map(char::from).eq(other.chars()),
            Self::Utf16(units) if units.len() == other.len() => {
                other.is_ascii() && mixed_equal(other.as_bytes(), units)
            }
            Self::Utf16(units) => utf16_equals_utf8(units, other),
        }
    }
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

#[inline]
pub(super) fn any_unit<T: Copy>(units: &[T], predicate: impl Fn(T) -> bool) -> bool {
    match units.len() {
        0..8 => units.iter().copied().any(predicate),
        8..32 => find_matching_block::<_, _, false, 8>(units, units, |unit, _| predicate(unit)).is_some(),
        32..128 => find_matching_block::<_, _, false, 32>(units, units, |unit, _| predicate(unit)).is_some(),
        _ => find_matching_block::<_, _, false, 128>(units, units, |unit, _| predicate(unit)).is_some(),
    }
}
impl<'a> Utf16View<'a> {
    /// Whether a one-byte representation can hold all the code units in the view.
    #[inline]
    pub fn fits_in_latin1(self) -> bool {
        match self {
            Self::Latin1(_) => true,
            Self::Utf16(units) => crate::StorageKind::for_utf16(units) != crate::StorageKind::Utf16,
        }
    }

    #[inline]
    pub(super) fn slice(self, range: core::ops::Range<usize>) -> Self {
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
            hash = hash.wrapping_add(self.unit(index) as u32);
            hash = hash.wrapping_add(hash << 10);
            hash ^= hash >> 6;
            index += 1;
        }
        hash = hash.wrapping_add(hash << 3);
        hash ^= hash >> 11;
        hash.wrapping_add(hash << 15)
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
            Self::Latin1(code_units) if code_units.is_ascii() => Some(code_units),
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

    pub fn to_utf16(&self) -> Vec<u16> {
        let mut code_units = Vec::with_capacity(self.len());
        self.append_to(&mut code_units);
        code_units
    }

    pub fn append_to(&self, output: &mut Vec<u16>) {
        match self {
            Self::Latin1(code_units) => output.extend(code_units.iter().copied().map(u16::from)),
            Self::Utf16(code_units) => output.extend_from_slice(code_units),
        }
    }
}

/// Hashes the code units of a string. Equal strings can have different storage, so this feeds the hasher the same
/// UTF-16 code units in the same groups regardless of the width of the storage.
pub fn hash_code_units<T: Copy + Into<u16>, H: Hasher>(units: &[T], state: &mut H) {
    let (chunks, rest) = units.as_chunks::<8>();
    // Up to seven code units fit in a word with their length. Send that word first, so that a short string needs only a
    // single write.
    let mut last = rest.len() as u128;
    for &unit in rest {
        last = (last << 16) | u128::from(unit.into());
    }
    if chunks.is_empty() {
        state.write_u128(last);
        return;
    }
    // The top bit is free. Set it to say that full chunks follow, with their count, keeping the input to the hasher
    // prefix-free.
    state.write_u128(last | (1 << 127));
    state.write_usize(chunks.len());
    for chunk in chunks {
        u16::hash_slice(&chunk.map(Into::into), state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_units(input: &str) -> Vec<u16> {
        input.encode_utf16().collect()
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
        let bytes = [b'B'; 99];
        let mut wide = [u16::from(b'B'); 99];
        for length in 0..=bytes.len() {
            let narrow = Utf16View::Latin1(&bytes[..length]);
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
