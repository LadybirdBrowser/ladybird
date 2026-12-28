/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Canonical ordering and composition during UTS #46 processing.

use super::{MappingError, expansions, mapping, status};

static TABLE: [u64; status::SLOTS] = include!(concat!(env!("OUT_DIR"), "/idna-compositions.rs"));
const MARK_CLASSES: &[u8; 256] = include_bytes!(concat!(env!("OUT_DIR"), "/idna-classes.bin"));

#[inline(always)]
fn mark_class(c: char) -> u8 {
    MARK_CLASSES[usize::from(mapping(c))]
}

#[inline]
fn compose_mark(starter: char, mark: char) -> Option<char> {
    let pair = status::pair(starter, mark);
    let mut index = status::slot(pair);
    loop {
        let entry = TABLE[index];
        if entry == 0 {
            return None;
        }
        if entry >> status::BITS == pair {
            return char::from_u32((entry as u32) & ((1 << status::BITS) - 1));
        }
        index = (index + 1) & (status::SLOTS - 1);
    }
}

// https://www.unicode.org/versions/latest/core-spec/chapter-3/#G24646
// Compose a leading consonant and vowel, or a syllable and final
// consonant. Keeping Hangul algorithmic saves 11,172 table entries.
#[inline]
pub(super) fn compose_second(a: char, b: char) -> Option<char> {
    const L: u32 = 0x1100;
    const V: u32 = 0x1161;
    const T: u32 = 0x11a7;
    const S: u32 = 0xac00;
    let x = u32::from(a);
    let y = u32::from(b);
    if y.wrapping_sub(V) < 21 {
        if x.wrapping_sub(L) >= 19 {
            return None;
        }
        char::from_u32(S + ((x - L) * 21 + (y - V)) * 28)
    } else if y.wrapping_sub(T + 1) < 27 {
        let syllable = x.wrapping_sub(S);
        if syllable >= 11172 || !syllable.is_multiple_of(28) {
            return None;
        }
        char::from_u32(x + (y - T))
    } else {
        compose_mark(a, b)
    }
}

#[inline]
fn decompose_mark(c: char) -> Option<(char, char)> {
    static REVERSE: [u16; status::SLOTS] = include!(concat!(env!("OUT_DIR"), "/idna-decompositions.rs"));
    const MASK: u32 = (1 << status::BITS) - 1;
    let mut index = status::slot(u64::from(c));
    loop {
        let slot = REVERSE[index];
        if slot == 0 {
            return None;
        }
        let entry = TABLE[usize::from(slot - 1)];
        if entry as u32 & MASK == u32::from(c) {
            return Some((
                char::from_u32((entry >> (status::BITS * 2)) as u32)?,
                char::from_u32((entry >> status::BITS) as u32 & MASK)?,
            ));
        }
        index = (index + 1) & (status::SLOTS - 1);
    }
}

pub(super) enum Mark {
    Append,
    Compose(char),
    Reorder(char, char),
    Normalize,
}

// If the new mark has to move left across part of a precomposed
// starter, first see if it could compose at its new position. If not,
// it leaves the starter unchanged and can follow the existing marks.
#[inline(always)]
pub(super) fn process_mark(prefix: &[char], mark: char, operation: u8) -> Mark {
    let Some(&last) = prefix.last() else {
        return Mark::Normalize;
    };
    let prior = mapping(last);
    if prior == status::VALID {
        return Mark::Append;
    }
    let class = MARK_CLASSES[usize::from(operation)];
    let prev = MARK_CLASSES[usize::from(prior)];
    if class != 0 {
        if prev > class {
            return Mark::Normalize;
        }
        if operation >= status::MARK || prev == class {
            return Mark::Append;
        }
    }
    let mut starter = last;
    let mut head = prior;
    if prev != 0 {
        if class == 0 {
            return Mark::Append;
        }
        let Some(&c) = prefix.iter().rev().skip(1).find(|&&c| mark_class(c) == 0) else {
            return Mark::Normalize;
        };
        starter = c;
        head = mapping(c);
    }
    let mut previous = None;
    let mut multiple = false;
    if class != 0
        && (matches!(head, status::RTL_COMPOSED | status::NORMALIZE)
            || (head >= status::STARTER && head - status::STARTER > operation - status::COMBINING))
    {
        while let Some((base, other)) = decompose_mark(starter)
            && mark_class(other) > class
        {
            multiple |= previous.is_some();
            previous = Some(other);
            starter = base;
        }
    }
    match compose_mark(starter, mark) {
        None => Mark::Append,
        Some(c) if starter == last => Mark::Compose(c),
        Some(c) if prev == 0 && !multiple => {
            let Some(previous) = previous else {
                return Mark::Normalize;
            };
            if let Some(composed) = compose_mark(c, previous) {
                Mark::Compose(composed)
            } else {
                Mark::Reorder(c, previous)
            }
        }
        _ => Mark::Normalize,
    }
}

// A mark can move left over other marks, including marks implicit
// in a precomposed starter. Normalize each run at most once.
#[inline(never)]
pub(super) fn order_marks(mapped: &mut [char], length: usize) -> Result<usize, MappingError> {
    if let Some(size) = try_order_marks(mapped, length, &mut [('\0', 0); 8]) {
        return Ok(size);
    }
    order_long_marks(mapped, length)
}

#[inline(never)]
fn order_long_marks(mapped: &mut [char], length: usize) -> Result<usize, MappingError> {
    let run = mapped[..length]
        .iter()
        .rev()
        .take_while(|&&c| mark_class(c) != 0)
        .count();
    // Only the starter can absorb marks, and it can absorb at most
    // three. A longer run would exceed the Punycode label limit.
    if run > 1003 {
        return Err(MappingError::Invalid);
    }
    let size = run + 3;
    let result = if size <= 32 {
        try_order_marks(mapped, length, &mut [('\0', 0); 32])
    } else {
        try_order_marks(mapped, length, &mut vec![('\0', 0); size])
    };
    result.ok_or(MappingError::Fallback)
}

#[inline(always)]
fn try_order_marks(mapped: &mut [char], length: usize, marks: &mut [(char, u8)]) -> Option<usize> {
    let mut first = marks.len();
    let mut start = length;
    let mut starter = loop {
        start = start.checked_sub(1)?;
        let c = mapped[start];
        let cc = mark_class(c);
        if cc == 0 {
            break c;
        }
        first = first.checked_sub(1)?;
        marks[first] = (c, cc);
    };
    if mapping(starter) > status::STARTER || matches!(mapping(starter), status::RTL_COMPOSED | status::NORMALIZE) {
        while let Some((a, b)) = decompose_mark(starter) {
            let cc = mark_class(b);
            if cc == 0 {
                break;
            }
            first = first.checked_sub(1)?;
            marks[first] = (b, cc);
            starter = a;
        }
    }
    if marks.len() - first > 16 {
        marks[first..].sort_by_key(|m| m.1);
    } else {
        for index in first + 1..marks.len() {
            let v = marks[index];
            let mut insert = index;
            while insert > first && marks[insert - 1].1 > v.1 {
                marks[insert] = marks[insert - 1];
                insert -= 1;
            }
            marks[insert] = v;
        }
    }
    if mapped.len() - start <= marks.len() - first {
        return None;
    }
    let mut end = start + 1;
    let mut blocked = 0;
    for &(c, cc) in &marks[first..] {
        if blocked < cc
            && let Some(result) = compose_mark(starter, c)
        {
            starter = result;
        } else {
            blocked = cc;
            mapped[end] = c;
            end += 1;
        }
    }
    mapped[start] = starter;
    Some(end)
}

#[inline]
pub(super) fn append_mark(
    mapped: &mut [char],
    length: usize,
    c: char,
    operation: u8,
    pending: &mut bool,
) -> Option<usize> {
    if *pending || (operation >= status::COMBINING && length > 0 && mapped[length - 1] == c) {
        *mapped.get_mut(length)? = c;
        return Some(length + 1);
    }
    match process_mark(&mapped[..length], c, operation) {
        Mark::Append => {
            *mapped.get_mut(length)? = c;
            Some(length + 1)
        }
        Mark::Compose(result) => {
            mapped[length - 1] = result;
            Some(length)
        }
        Mark::Reorder(starter, other) => {
            *mapped.get_mut(length)? = other;
            mapped[length - 1] = starter;
            Some(length + 1)
        }
        Mark::Normalize => {
            if operation >= status::MARK
                && length >= 2
                && mark_class(mapped[length - 2]) <= MARK_CLASSES[usize::from(operation)]
            {
                *mapped.get_mut(length)? = mapped[length - 1];
                mapped[length - 1] = c;
                return Some(length + 1);
            }
            *mapped.get_mut(length)? = c;
            *pending = true;
            Some(length + 1)
        }
    }
}

// Some mappings, including halfwidth voiced sound marks, begin with a
// character that interacts with the preceding output.
#[inline(never)]
pub(super) fn append_mapping(
    mapped: &mut [char],
    mut length: usize,
    c: char,
    bidi: &mut bool,
    pending: &mut bool,
) -> Result<Option<usize>, MappingError> {
    let (replacement, rtl) = expansions::get(c);
    *bidi |= rtl;
    for &ch in replacement {
        let operation = mapping(ch);
        if *pending && operation < status::COMBINING {
            length = order_marks(mapped, length)?;
            *pending = false;
        }
        if operation == status::SECOND {
            if length > 0
                && let Some(result) = compose_second(mapped[length - 1], ch)
            {
                mapped[length - 1] = result;
                continue;
            }
        } else if operation != status::VALID {
            if operation == status::SPACING_MARK || operation >= status::TRAILING_MARK {
                if length == 0 || mapped[length - 1] == '.' {
                    return Err(MappingError::Invalid);
                }
                if operation >= status::TRAILING_MARK {
                    let Some(end) = append_mark(mapped, length, ch, operation, pending) else {
                        return Ok(None);
                    };
                    length = end;
                    continue;
                }
            } else {
                return Ok(None);
            }
        }
        *mapped.get_mut(length).ok_or(MappingError::Fallback)? = ch;
        length += 1;
    }
    Ok(Some(length))
}
