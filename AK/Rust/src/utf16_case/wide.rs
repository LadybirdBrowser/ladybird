/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Root case mapping for strings stored as UTF-16. Most cased text
//! uses the first few scripts. Read a single entry per unit to find
//! the final length and width before allocating anything.

use super::flags::*;
use crate::unicode_utils::{decode_utf16_surrogate_pair, is_utf16_high_surrogate, is_utf16_low_surrogate};
use crate::utf16_view::any_unit;
use crate::{
    MAX_LENGTH_IN_CODE_UNITS, MAX_SHORT_UTF16_LENGTH, StorageKind, Utf16String, Utf16StringBuilder, Utf16View,
};
use std::mem::MaybeUninit;

include!(concat!(env!("OUT_DIR"), "/utf16_case_tables.rs"));

const NEEDS_FIXUP: u32 = CAPITAL_SIGMA | (3 << EXTRA_SHIFT);

pub(super) fn map<const UPPERCASE: bool>(string: &Utf16String, units: &[u16], limit: usize) -> Option<Utf16String> {
    if units.len() > limit {
        return None;
    }
    let change = ascii_change::<UPPERCASE>(units);
    if let Some(change) = change {
        if !change {
            return Some(string.clone());
        }
        let mapped = if UPPERCASE {
            string.map_ascii_wide::<b'a'>(units)
        } else {
            string.map_ascii_wide::<b'A'>(units)
        };
        return Some(mapped);
    }
    map_cased::<UPPERCASE>(string, units, limit)
}

// Conservative ranges that include every non-ASCII case mapping.
// Check only high surrogates that may start a cased pair.
pub(super) fn ascii_case_is_sufficient(units: &[u16]) -> bool {
    !any_unit(units, |unit| {
        (0x0080..0x0600).contains(&unit)
            | (0x1080..0x2000).contains(&unit)
            | (0x2100..0x2e00).contains(&unit)
            | (0xa600..0xac00).contains(&unit)
            | (FIRST_CASED_HIGH..=LAST_CASED_HIGH).contains(&unit)
            | ((unit | 0x0400) >= 0xff00)
    })
}

// Return None if any non-ASCII letter might need mapping. Otherwise
// remember whether an ASCII letter changes, so an unchanged string
// only needs to be scanned once.
fn ascii_change<const UPPERCASE: bool>(units: &[u16]) -> Option<bool> {
    let first = if UPPERCASE { b'a' } else { b'A' };
    #[cfg(target_arch = "x86_64")]
    if units.len() >= 8 && is_x86_feature_detected!("avx512bw") {
        // SAFETY: The target supports 16-bit permutes and variable shifts.
        return unsafe { ascii_change_vectors(units, first) };
    }
    if units.len() >= 8 {
        if ascii_case_is_sufficient(units) {
            return Some(any_unit(units, |unit| unit.wrapping_sub(u16::from(first)) < 26));
        }
        return None;
    }
    let mut change = false;
    for &unit in units {
        if CASED_PAGES[usize::from(unit >> 11)] & (1 << ((unit >> 7) & 15)) != 0
            || (FIRST_CASED_HIGH..=LAST_CASED_HIGH).contains(&unit)
        {
            return None;
        }
        change |= unit.wrapping_sub(u16::from(first)) < 26;
    }
    Some(change)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn ascii_change_vectors(units: &[u16], first: u8) -> Option<bool> {
    use core::arch::x86_64::*;
    // One bit for each group of 128 code units, all in one register.
    // SAFETY: There are exactly 32 page masks.
    let pages = unsafe { _mm512_loadu_si512(CASED_PAGES.as_ptr().cast()) };
    let mut change = 0;
    let mut check = |values: __m512i| {
        let masks = _mm512_permutexvar_epi16(_mm512_srli_epi16::<11>(values), pages);
        let bits = _mm512_and_si512(_mm512_srli_epi16::<7>(values), _mm512_set1_epi16(15));
        let other = _mm512_test_epi16_mask(_mm512_srlv_epi16(masks, bits), _mm512_set1_epi16(1));
        let high = _mm512_cmple_epu16_mask(
            _mm512_sub_epi16(values, _mm512_set1_epi16(FIRST_CASED_HIGH as i16)),
            _mm512_set1_epi16((LAST_CASED_HIGH - FIRST_CASED_HIGH) as i16),
        );
        change |= _mm512_cmplt_epu16_mask(
            _mm512_sub_epi16(values, _mm512_set1_epi16(i16::from(first))),
            _mm512_set1_epi16(26),
        );
        other | high == 0
    };
    let (blocks, tail) = units.as_chunks::<32>();
    for block in blocks {
        // SAFETY: Each block contains exactly 32 code units.
        if !check(unsafe { _mm512_loadu_si512(block.as_ptr().cast()) }) {
            return None;
        }
    }
    if !tail.is_empty() {
        let active = (1u32 << tail.len()) - 1;
        // SAFETY: Only read the active units. Zero padding is uncased.
        if !check(unsafe { _mm512_maskz_loadu_epi16(active, tail.as_ptr().cast()) }) {
            return None;
        }
    }
    Some(change != 0)
}

fn map_cased<const UPPERCASE: bool>(string: &Utf16String, units: &[u16], limit: usize) -> Option<Utf16String> {
    let table = if UPPERCASE { &UPPER } else { &LOWER };
    let limit = limit.min(MAX_LENGTH_IN_CODE_UNITS);
    if let Some(mapping) = TableMapping::analyze(units, table) {
        if mapping.flags & CHANGED == 0 {
            return Some(string.clone());
        }
        let length = units.len().checked_add(mapping.extra)?;
        if length > limit {
            return None;
        }
        let wide = mapping.flags & (WIDE_SUFFIX | 0xff00) != 0;
        if wide && length > MAX_SHORT_UTF16_LENGTH {
            let result = Utf16String::create_uninitialized(length, StorageKind::Utf16);
            // SAFETY: The new string holds exactly `length` aligned UTF-16 units.
            let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), length) };
            if mapping.extra == 0 {
                mapping.write(output);
            } else {
                mapping.expand(output);
            }
            return Some(result);
        }
        if !wide && mapping.extra == 0 && length >= size_of::<usize>() {
            let result = Utf16String::create_uninitialized(length, StorageKind::one_byte(mapping.flags & 0x80 == 0));
            for (index, &unit) in units.iter().enumerate() {
                // SAFETY: All units index the table and map to one byte each.
                unsafe {
                    result
                        .long_storage()
                        .add(index)
                        .write(*table.get_unchecked(unit as usize) as u8);
                }
            }
            return Some(result);
        }
    } else if units.len() > MAX_SHORT_UTF16_LENGTH
        && !any_unit(units, |u| (u > 0x7f) & (u.wrapping_sub(0xd800) >= 2048))
        && let Some(mapped) = map_ascii_and_surrogates::<UPPERCASE>(string, units)
    {
        return Some(mapped);
    }
    map_blocks::<UPPERCASE>(string, units, table, limit)
}

struct TableMapping<'a> {
    units: &'a [u16],
    table: &'static [u32],
    flags: u32,
    extra: usize,
}

impl<'a> TableMapping<'a> {
    fn analyze(units: &'a [u16], table: &'static [u32]) -> Option<Self> {
        let mut flags = 0u32;
        // The input is at most i32::MAX units, each adding at most two.
        let mut extra = 0u32;
        if units.len() >= 32 {
            if any_unit(units, |unit| unit as usize >= table.len()) {
                return None;
            }
            // Checking the whole range first lets LLVM gather entries and
            // reduce both the flags and the lengths in vectors.
            for &unit in units {
                // SAFETY: Every index is in range.
                let value = unsafe { *table.get_unchecked(unit as usize) };
                flags |= value;
                extra += value >> EXTRA_SHIFT;
            }
        } else {
            for &unit in units {
                let value = *table.get(unit as usize)?;
                flags |= value;
                extra += value >> EXTRA_SHIFT;
            }
        }
        Some(Self {
            units,
            table,
            flags,
            extra: extra as usize,
        })
    }

    fn write(&self, output: &mut [MaybeUninit<u16>]) {
        let units = self.units;
        assert_eq!(output.len(), units.len());
        #[cfg(not(target_arch = "x86_64"))]
        let start = 0;
        #[cfg(target_arch = "x86_64")]
        let start = if units.len() >= 16 && is_x86_feature_detected!("avx512bw") {
            // SAFETY: All inputs index the table, and each has one output slot.
            unsafe { map_vectors::<false>(units, self.table, output) }
        } else {
            0
        };
        for (&unit, slot) in units[start..].iter().zip(&mut output[start..]) {
            // SAFETY: analyze checked the entire input.
            slot.write(unsafe { *self.table.get_unchecked(unit as usize) } as u16);
        }
        if self.flags & CAPITAL_SIGMA == 0 {
            return;
        }
        // With no uncased characters, only the last non-ignorable
        // character can be a final sigma.
        if self.flags & UNCASED == 0 {
            let last = if self.flags & CASE_IGNORABLE == 0 {
                Some(units.len() - 1)
            } else {
                units
                    .iter()
                    .rposition(|&unit| self.table[unit as usize] & CASE_IGNORABLE == 0)
            };
            if let Some(index) = last
                && units[index] == 0x3a3
                && index != 0
            {
                output[index].write(sigma(units, index));
            }
        } else {
            for index in Utf16View::Utf16(units).matching_positions(|u| u == 0x3a3) {
                output[index].write(sigma(units, index));
            }
        }
    }

    fn expand(&self, output: &mut [MaybeUninit<u16>]) {
        assert_eq!(output.len(), self.units.len() + self.extra);
        let mut offset = 0;
        let mut index = 0;
        while index < self.units.len() {
            // Long runs between expansions can use the same gather as a
            // fixed-width mapping. Process dense expansions directly.
            #[cfg(target_arch = "x86_64")]
            if self.extra <= self.units.len() / 8
                && self.units.len() - index >= 16
                && is_x86_feature_detected!("avx512bw")
            {
                // SAFETY: Each remaining input has at least one output
                // slot and analyze checked all table indices.
                let count = unsafe { map_vectors::<true>(&self.units[index..], self.table, &mut output[offset..]) };
                offset += count;
                index += count;
                if index == self.units.len() {
                    break;
                }
            }
            let value = self.table[self.units[index] as usize];
            let first = if value & CAPITAL_SIGMA != 0 {
                sigma(self.units, index)
            } else {
                value as u16
            };
            output[offset].write(first);
            offset += 1;
            let count = (value >> EXTRA_SHIFT) as usize;
            if count != 0 {
                let tail = suffix(value);
                output[offset].write(tail[0]);
                if count == 2 {
                    output[offset + 1].write(tail[1]);
                }
                offset += count;
            }
            index += 1;
        }
        debug_assert_eq!(offset, output.len());
    }
}

#[inline]
fn suffix(value: u32) -> [u16; 2] {
    SUFFIXES[((value >> SUFFIX_SHIFT) as u8) as usize]
}

/// Write one unit per input. If `EXPAND`, stop before the first
/// expansion or contextual mapping, or before the final partial block.
///
/// # Safety
///
/// All inputs must index `table` and `output` must hold at least one
/// unit per input. The input must contain at least 16 units.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn map_vectors<const EXPAND: bool>(units: &[u16], table: &[u32], output: &mut [MaybeUninit<u16>]) -> usize {
    use core::arch::x86_64::*;
    let mut convert = |block: &[u16; 16], start: usize| {
        // SAFETY: Load a full block and gather only in-range entries.
        // Store the low 16 bits in the corresponding output slots. If
        // the block contains a fixup, the caller overwrites the suffix.
        let mapped = unsafe {
            let indices = _mm512_cvtepu16_epi32(_mm256_loadu_si256(block.as_ptr().cast()));
            let mapped = _mm512_i32gather_epi32::<4>(indices, table.as_ptr().cast());
            _mm512_mask_cvtepi32_storeu_epi16(output.as_mut_ptr().add(start).cast(), 0xffff, mapped);
            mapped
        };
        if EXPAND {
            _mm512_test_epi32_mask(mapped, _mm512_set1_epi32(NEEDS_FIXUP as i32))
        } else {
            0
        }
    };
    let (blocks, tail) = units.as_chunks::<16>();
    for (index, block) in blocks.iter().enumerate() {
        let fixups = convert(block, index * 16);
        if fixups != 0 {
            return index * 16 + fixups.trailing_zeros() as usize;
        }
    }
    if !tail.is_empty() && !EXPAND {
        // Overlap the last block, writing the same units twice.
        convert(units.last_chunk().unwrap(), units.len() - 16);
        return units.len();
    }
    units.len() - tail.len()
}

// A capital sigma lowercases to the final form only when preceded by
// a cased character and not followed by one, ignoring Case_Ignorable
// characters on both sides. No search can cross another sigma.
#[inline]
fn sigma(units: &[u16], index: usize) -> u16 {
    fn cased<'a, const BEFORE: bool>(mut input: impl Iterator<Item = &'a u16>) -> bool {
        while let Some(&unit) = input.next() {
            let flags = if let Some(&entry) = LOWER.get(unit as usize) {
                entry
            } else {
                let code_point = if BEFORE && is_utf16_low_surrogate(unit) {
                    let Some(&high) = input.next() else {
                        return false;
                    };
                    if !is_utf16_high_surrogate(high) {
                        return false;
                    }
                    decode_utf16_surrogate_pair(high, unit)
                } else if !BEFORE && is_utf16_high_surrogate(unit) {
                    let Some(&low) = input.next() else {
                        return false;
                    };
                    if !is_utf16_low_surrogate(low) {
                        return false;
                    }
                    decode_utf16_surrogate_pair(unit, low)
                } else {
                    u32::from(unit)
                };
                other_context(code_point)
            };
            if flags & CASE_IGNORABLE == 0 {
                return flags & UNCASED == 0;
            }
        }
        false
    }
    if cased::<true>(units[..index].iter().rev()) && !cased::<false>(units[index + 1..].iter()) {
        0x3c2
    } else {
        0x3c3
    }
}

fn other_context(code_point: u32) -> u32 {
    // Each run stores its start and two context bits. The first starts
    // at U+0000 and the unpaired surrogates lie in an uncased run.
    let index = CONTEXTS.partition_point(|entry| entry >> 2 <= code_point);
    (CONTEXTS[index - 1] & 3) << CONTEXT_SHIFT
}

/// Return None for a pair whose mapping changes more than the low surrogate.
#[inline]
fn map_low_surrogate<const UPPERCASE: bool>(previous: u16, unit: u16) -> Option<u16> {
    // Only some versions of Unicode have such a pair, so test with U+1E922.
    #[cfg(test)]
    if (previous, unit) == (0xd83a, 0xdd22) {
        return None;
    }
    let (mapped, others) = if UPPERCASE {
        (upper_supplementary(previous, unit), &UPPER_SUPPLEMENTARY_OTHERS[..])
    } else {
        (lower_supplementary(previous, unit), &LOWER_SUPPLEMENTARY_OTHERS[..])
    };
    (!others.contains(&(previous, unit))).then_some(mapped)
}

// Mapping most supplementary letters changes only the low surrogate.
// Return None at the first other one. An unpaired low surrogate cannot
// match any of the generated pairs.
fn map_ascii_and_surrogates<const UPPERCASE: bool>(string: &Utf16String, units: &[u16]) -> Option<Utf16String> {
    let output = Utf16String::create_uninitialized(units.len(), StorageKind::Utf16);
    let mut previous = 0;
    for (index, &unit) in units.iter().enumerate() {
        let mapped = if is_utf16_low_surrogate(unit) {
            map_low_surrogate::<UPPERCASE>(previous, unit)?
        } else {
            let first = if UPPERCASE { b'a' } else { b'A' };
            unit ^ (u16::from(unit.wrapping_sub(u16::from(first)) < 26) << 5)
        };
        previous = unit;
        // SAFETY: Exactly one slot per input code unit.
        unsafe {
            output.long_storage().cast::<u16>().add(index).write(mapped);
        }
    }
    Some(if output == *string { string.clone() } else { output })
}

// Write the mapping of any character, and return its length.
fn map_character<const UPPERCASE: bool>(code_point: u32, output: &mut [u16]) -> usize {
    let character = char::from_u32(code_point).unwrap();
    let mut length = 0;
    let mut append = |c: char| length += c.encode_utf16(&mut output[length..]).len();
    if UPPERCASE {
        character.to_uppercase().for_each(&mut append);
    } else {
        character.to_lowercase().for_each(&mut append);
    }
    length
}

// Keep small results on the stack. For mixed scripts, defer allocation
// until the first changed block, then append whole blocks to the builder.
fn map_blocks<const UPPERCASE: bool>(
    string: &Utf16String,
    units: &[u16],
    table: &[u32],
    limit: usize,
) -> Option<Utf16String> {
    const BLOCK: usize = 64;
    let mut builder = Utf16StringBuilder::new();
    let mut previous = 0;
    let mut start = 0;
    while start < units.len() {
        let mut end = units.len().min(start + BLOCK);
        // Keep pairs whole, since a mapping can replace both surrogates.
        if end < units.len() && is_utf16_high_surrogate(units[end - 1]) && is_utf16_low_surrogate(units[end]) {
            end -= 1;
        }
        let block = &units[start..end];
        // Full case mapping can expand one unit into as many as three.
        let mut buffer = [0; 3 * BLOCK];
        let mut filled = 0;
        for (index, &unit) in block.iter().enumerate() {
            let mapped = if let Some(&value) = table.get(unit as usize) {
                if value & NEEDS_FIXUP == 0 {
                    value as u16
                } else if value & CAPITAL_SIGMA != 0 {
                    sigma(units, start + index)
                } else {
                    let count = (value >> EXTRA_SHIFT) as usize;
                    let tail = suffix(value);
                    buffer[filled] = value as u16;
                    filled += 1;
                    if count == 2 {
                        buffer[filled] = tail[0];
                        filled += 1;
                    }
                    tail[count - 1]
                }
            } else if is_utf16_low_surrogate(unit) {
                if let Some(low) = map_low_surrogate::<UPPERCASE>(previous, unit) {
                    low
                } else {
                    // Replace the high surrogate too.
                    filled -= 1;
                    let code_point = decode_utf16_surrogate_pair(previous, unit);
                    filled += map_character::<UPPERCASE>(code_point, &mut buffer[filled..]);
                    previous = unit;
                    continue;
                }
            } else if CHANGED_BLOCKS[unit as usize >> 10] & (1 << ((unit >> 5) & 31)) == 0 {
                unit
            } else {
                filled += map_character::<UPPERCASE>(u32::from(unit), &mut buffer[filled..]);
                previous = unit;
                continue;
            };
            previous = unit;
            buffer[filled] = mapped;
            filled += 1;
        }
        let mapped = &buffer[..filled];
        if builder.is_empty() {
            if mapped == block {
                start = end;
                continue;
            }
            let capacity = units.len() - block.len() + filled;
            if capacity > limit {
                return None;
            }
            if block.len() == units.len() {
                return Some(Utf16String::from_utf16(mapped));
            }
            builder = Utf16StringBuilder::with_utf16_capacity(capacity);
            builder.append_utf16(&units[..start]);
        }
        if filled > limit - builder.len() {
            return None;
        }
        builder.append_utf16(mapped);
        start = end;
    }
    if builder.is_empty() {
        Some(string.clone())
    } else {
        Some(builder.into_utf16_string())
    }
}
