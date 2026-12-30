/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Scans over runs of input code units.
//!
//! A scan for the end of a run looks at a block of 16 code units at a time: it asks of all of them at once which ones
//! end the run, and gets a few bits for each. Most runs in markup are over within a block or two, so a scan has nothing
//! to set up and its first block is as cheap as any other.
//!
//! The scans that only count look at a fixed-size chunk of code units at a time with no early exits inside a chunk,
//! which is the shape the compiler turns into vector instructions for whatever the target CPU has.

use crate::token::Position;
use ak::Utf16View;

/// A code unit of the input stream, in either of the forms it is stored in.
pub trait CodeUnit: Copy + Default + Eq + Into<u16> + From<u8> {
    /// Loads a block of code units as bytes, with every code unit above U+00FE as 0xFF.
    ///
    /// # Safety
    /// `BLOCK_SIZE` code units must be readable at `code_units`.
    unsafe fn load_block(code_units: *const Self) -> block::Block;

    /// A match of each code unit of a block that is a surrogate.
    ///
    /// # Safety
    /// `BLOCK_SIZE` code units must be readable at `code_units`.
    unsafe fn surrogates_in_block(code_units: *const Self) -> block::Block;

    fn view(code_units: &[Self]) -> Utf16View<'_>;
}

impl CodeUnit for u8 {
    #[inline(always)]
    unsafe fn load_block(code_units: *const u8) -> block::Block {
        unsafe { block::load_narrow(code_units) }
    }

    #[inline(always)]
    unsafe fn surrogates_in_block(_: *const u8) -> block::Block {
        block::nothing()
    }

    #[inline(always)]
    fn view(code_units: &[u8]) -> Utf16View<'_> {
        Utf16View::Latin1(code_units)
    }
}

impl CodeUnit for u16 {
    #[inline(always)]
    unsafe fn load_block(code_units: *const u16) -> block::Block {
        unsafe { block::load_wide(code_units) }
    }

    #[inline(always)]
    unsafe fn surrogates_in_block(code_units: *const u16) -> block::Block {
        unsafe { block::surrogates(code_units) }
    }

    #[inline(always)]
    fn view(code_units: &[u16]) -> Utf16View<'_> {
        Utf16View::Utf16(code_units)
    }
}

use block::BLOCK_SIZE;

// NB: Each block module has the same items. A match is a block whose bytes are all ones where a code unit matches, and
//     zero elsewhere. The positions of a match are a word with POSITION_STRIDE bits for each code unit of the block, in
//     order from the lowest bit, which are all ones where it matches and zero elsewhere. The bits above those of the
//     block are zero.

#[cfg(target_arch = "x86_64")]
mod block {
    use core::arch::x86_64::*;

    pub(super) const BLOCK_SIZE: usize = 16;
    pub(super) const POSITION_STRIDE: u32 = 1;
    pub type Block = __m128i;

    #[inline(always)]
    pub unsafe fn load_narrow(code_units: *const u8) -> Block {
        unsafe { _mm_loadu_si128(code_units.cast()) }
    }

    #[inline(always)]
    pub unsafe fn load_wide(code_units: *const u16) -> Block {
        unsafe {
            // NB: x - saturating_sub(x, 0xFF) is min(x, 0xFF), with nothing that every x86-64 CPU doesn't have.
            let limit = _mm_set1_epi16(0xFF);
            let low = _mm_loadu_si128(code_units.cast());
            let high = _mm_loadu_si128(code_units.add(8).cast());
            let low = _mm_sub_epi16(low, _mm_subs_epu16(low, limit));
            let high = _mm_sub_epi16(high, _mm_subs_epu16(high, limit));
            _mm_packus_epi16(low, high)
        }
    }

    #[inline(always)]
    pub unsafe fn surrogates(code_units: *const u16) -> Block {
        unsafe {
            let top_bits = _mm_set1_epi16(0xF800u16 as i16);
            let surrogate = _mm_set1_epi16(0xD800u16 as i16);
            let low = _mm_loadu_si128(code_units.cast());
            let high = _mm_loadu_si128(code_units.add(8).cast());
            let low = _mm_cmpeq_epi16(_mm_and_si128(low, top_bits), surrogate);
            let high = _mm_cmpeq_epi16(_mm_and_si128(high, top_bits), surrogate);
            // NB: Packing with signed saturation makes a lane of all ones a byte of all ones.
            _mm_packs_epi16(low, high)
        }
    }

    /// A match of no code unit.
    #[inline(always)]
    pub fn nothing() -> Block {
        // SAFETY: SSE2 is part of every x86-64 target.
        unsafe { _mm_setzero_si128() }
    }

    /// A match of each code unit of a block that is `byte`.
    #[inline(always)]
    pub fn equal_to(block: Block, byte: u8) -> Block {
        // SAFETY: SSE2 is part of every x86-64 target.
        unsafe { _mm_cmpeq_epi8(block, _mm_set1_epi8(byte as i8)) }
    }

    /// A match of each code unit that either of two matches has.
    #[inline(always)]
    pub fn either(a: Block, b: Block) -> Block {
        // SAFETY: SSE2 is part of every x86-64 target.
        unsafe { _mm_or_si128(a, b) }
    }

    /// The positions of a match.
    #[inline(always)]
    pub fn positions(matches: Block) -> u64 {
        // SAFETY: SSE2 is part of every x86-64 target.
        u64::from(unsafe { _mm_movemask_epi8(matches) } as u32)
    }

    /// The positions of the code units of a block that are above U+007F.
    #[inline(always)]
    pub fn non_ascii(block: Block) -> u64 {
        // NB: The top bit of a byte is what positions() takes from it.
        positions(block)
    }

    /// Whether any code unit of a block is above U+007F.
    #[inline(always)]
    pub fn has_non_ascii(block: Block) -> bool {
        non_ascii(block) != 0
    }
}

#[cfg(target_arch = "aarch64")]
mod block {
    use core::arch::aarch64::*;

    pub(super) const BLOCK_SIZE: usize = 16;
    pub(super) const POSITION_STRIDE: u32 = 4;
    pub type Block = uint8x16_t;

    #[inline(always)]
    pub unsafe fn load_narrow(code_units: *const u8) -> Block {
        unsafe { vld1q_u8(code_units) }
    }

    #[inline(always)]
    pub unsafe fn load_wide(code_units: *const u16) -> Block {
        unsafe {
            vcombine_u8(
                vqmovn_u16(vld1q_u16(code_units)),
                vqmovn_u16(vld1q_u16(code_units.add(8))),
            )
        }
    }

    #[inline(always)]
    pub unsafe fn surrogates(code_units: *const u16) -> Block {
        unsafe {
            let top_bits = vdupq_n_u16(0xF800);
            let surrogate = vdupq_n_u16(0xD800);
            let low = vceqq_u16(vandq_u16(vld1q_u16(code_units), top_bits), surrogate);
            let high = vceqq_u16(vandq_u16(vld1q_u16(code_units.add(8)), top_bits), surrogate);
            vcombine_u8(vmovn_u16(low), vmovn_u16(high))
        }
    }

    /// A match of no code unit.
    #[inline(always)]
    pub fn nothing() -> Block {
        // SAFETY: NEON is part of every AArch64 target.
        unsafe { vdupq_n_u8(0) }
    }

    /// A match of each code unit of a block that is `byte`.
    #[inline(always)]
    pub fn equal_to(block: Block, byte: u8) -> Block {
        // SAFETY: NEON is part of every AArch64 target.
        unsafe { vceqq_u8(block, vdupq_n_u8(byte)) }
    }

    /// A match of each code unit that either of two matches has.
    #[inline(always)]
    pub fn either(a: Block, b: Block) -> Block {
        // SAFETY: NEON is part of every AArch64 target.
        unsafe { vorrq_u8(a, b) }
    }

    /// The positions of a match.
    #[inline(always)]
    pub fn positions(matches: Block) -> u64 {
        // NB: Shifting each 16-bit lane right by four bits and narrowing it to 8 bits keeps the high four bits of its
        //     first byte and the low four bits of its second, which is four bits for each byte, in order.
        // SAFETY: NEON is part of every AArch64 target.
        unsafe { vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(matches)))) }
    }

    /// The positions of the code units of a block that are above U+007F.
    #[inline(always)]
    pub fn non_ascii(block: Block) -> u64 {
        // SAFETY: NEON is part of every AArch64 target.
        positions(unsafe { vcgeq_u8(block, vdupq_n_u8(0x80)) })
    }

    /// Whether any code unit of a block is above U+007F.
    #[inline(always)]
    pub fn has_non_ascii(block: Block) -> bool {
        // SAFETY: NEON is part of every AArch64 target.
        unsafe { vmaxvq_u8(block) >= 0x80 }
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod block {
    pub(super) const BLOCK_SIZE: usize = 16;
    pub(super) const POSITION_STRIDE: u32 = 1;
    pub type Block = [u8; BLOCK_SIZE];

    #[inline(always)]
    pub unsafe fn load_narrow(code_units: *const u8) -> Block {
        unsafe { core::ptr::read_unaligned(code_units.cast()) }
    }

    #[inline(always)]
    pub unsafe fn load_wide(code_units: *const u16) -> Block {
        core::array::from_fn(|i| unsafe { core::ptr::read_unaligned(code_units.add(i)) }.min(0xFF) as u8)
    }

    #[inline(always)]
    pub unsafe fn surrogates(code_units: *const u16) -> Block {
        core::array::from_fn(|i| {
            let code_unit = unsafe { core::ptr::read_unaligned(code_units.add(i)) };
            if code_unit & 0xF800 == 0xD800 { 0xFF } else { 0 }
        })
    }

    #[inline(always)]
    fn bits_of(block: Block, test: impl Fn(u8) -> bool) -> u64 {
        block
            .iter()
            .enumerate()
            .fold(0, |bits, (i, &byte)| bits | u64::from(test(byte)) << i)
    }

    /// A match of no code unit.
    #[inline(always)]
    pub fn nothing() -> Block {
        [0; BLOCK_SIZE]
    }

    /// A match of each code unit of a block that is `byte`.
    #[inline(always)]
    pub fn equal_to(block: Block, byte: u8) -> Block {
        block.map(|code_unit| if code_unit == byte { 0xFF } else { 0 })
    }

    /// A match of each code unit that either of two matches has.
    #[inline(always)]
    pub fn either(a: Block, b: Block) -> Block {
        core::array::from_fn(|i| a[i] | b[i])
    }

    /// The positions of a match.
    #[inline(always)]
    pub fn positions(matches: Block) -> u64 {
        bits_of(matches, |byte| byte != 0)
    }

    /// The positions of the code units of a block that are above U+007F.
    #[inline(always)]
    pub fn non_ascii(block: Block) -> u64 {
        bits_of(block, |code_unit| code_unit >= 0x80)
    }

    /// Whether any code unit of a block is above U+007F.
    #[inline(always)]
    pub fn has_non_ascii(block: Block) -> bool {
        block.iter().any(|&code_unit| code_unit >= 0x80)
    }
}

const CHUNK_SIZE: usize = 32;

/// Whether a code unit of a block before the one at `stop`, which is less than `BLOCK_SIZE`, is above U+007F.
#[inline(always)]
fn has_non_ascii_before(bytes: block::Block, stop: u32) -> bool {
    // OPTIMIZATION: One test of the whole block says whether any of it is above U+007F, and only then are the positions
    //               of those code units found.
    block::has_non_ascii(bytes) && block::non_ascii(bytes) & ((1u64 << (stop * block::POSITION_STRIDE)) - 1) != 0
}

/// The offset of the first code unit that is one of `stops` or a surrogate, or the length of `code_units` if there is
/// none. `seen_non_ascii` is set if a code unit before it is above U+007F.
#[inline(always)]
fn find_first<T: CodeUnit, const N: usize>(code_units: &[T], stops: [u8; N], seen_non_ascii: &mut bool) -> usize {
    // The bytes of the block at `block`, and the positions of the code units in it that end the scan.
    let scan_block = |block: *const T| {
        // SAFETY: Both callers pass a pointer to `BLOCK_SIZE` code units.
        let (bytes, surrogates) = unsafe { (T::load_block(block), T::surrogates_in_block(block)) };
        // OPTIMIZATION: The matches of all stops are combined first, and the positions are found once, for the
        //               combined match.
        let stops = stops.iter().fold(surrogates, |matches, &stop| {
            block::either(matches, block::equal_to(bytes, stop))
        });
        (bytes, block::positions(stops))
    };

    let mut offset = 0;
    while offset + BLOCK_SIZE <= code_units.len() {
        let (bytes, stops) = scan_block(code_units[offset..].as_ptr());
        if stops != 0 {
            let stop = stops.trailing_zeros() / block::POSITION_STRIDE;
            *seen_non_ascii |= has_non_ascii_before(bytes, stop);
            return offset + stop as usize;
        }
        *seen_non_ascii |= block::has_non_ascii(bytes);
        offset += BLOCK_SIZE;
    }

    // NB: What is left is less than a block, and is looked at as the start of one that ends the scan after it.
    let remaining = code_units.len() - offset;
    let mut last_block = [T::default(); BLOCK_SIZE];
    last_block[..remaining].copy_from_slice(&code_units[offset..]);
    let (bytes, stops) = scan_block(last_block.as_ptr());
    let end = 1u64 << (remaining as u32 * block::POSITION_STRIDE);
    let stop = (stops | end).trailing_zeros() / block::POSITION_STRIDE;
    *seen_non_ascii |= has_non_ascii_before(bytes, stop);
    offset + stop as usize
}

/// The number of U+0020 SPACE code units at the start of `code_units`.
pub fn space_run<T: CodeUnit>(code_units: &[T]) -> usize {
    // OPTIMIZATION: Indentation is often more than a few spaces, so a block of code units is looked at at once.
    let mut offset = 0;
    while offset + BLOCK_SIZE <= code_units.len() {
        // SAFETY: `BLOCK_SIZE` code units are readable at `offset`, which the loop condition checks.
        let bytes = unsafe { T::load_block(code_units[offset..].as_ptr()) };
        // NB: A code unit above U+00FE loads as 0xFF, so only a space loads as one. The complement of the positions has
        //     its lowest set bit at the first code unit that is not a space, and none below BLOCK_SIZE times
        //     POSITION_STRIDE if there is none.
        let spaces = block::positions(block::equal_to(bytes, b' '));
        let length = (!spaces).trailing_zeros() / block::POSITION_STRIDE;
        if (length as usize) < BLOCK_SIZE {
            return offset + length as usize;
        }
        offset += BLOCK_SIZE;
    }
    let rest = code_units[offset..]
        .iter()
        .take_while(|&&code_unit| code_unit.into() == u16::from(b' '))
        .count();
    offset + rest
}

/// The bytes of `name`, which has to be ASCII, if they fit in `buffer`.
#[inline(always)]
pub fn ascii_name_bytes<'a, T: CodeUnit, const N: usize>(name: &'a [T], buffer: &'a mut [u8; N]) -> Option<&'a [u8]> {
    let bytes = buffer.get_mut(..name.len())?;
    // OPTIMIZATION: Code units of one byte each are the bytes already, so they are not copied.
    if let Utf16View::Latin1(latin1) = T::view(name) {
        return Some(latin1);
    }
    for (byte, &code_unit) in bytes.iter_mut().zip(name) {
        *byte = code_unit.into() as u8;
    }
    Some(bytes)
}

/// A run of code units at the start of some input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Run {
    pub length: usize,
    pub is_ascii: bool,
}

/// The run of code units at the start of `code_units` that the data and RCDATA states emit as they are: everything
/// up to the first U+003C (<), U+0026 (&), U+0000 NULL, U+000D CR, or surrogate that isn't half of a pair.
pub fn data_run<T: CodeUnit>(code_units: &[T]) -> Run {
    text_run(code_units, [b'<', b'&', 0, b'\r'])
}

/// The run of code units at the start of `code_units` that the RAWTEXT and script data states emit as they are:
/// everything up to the first U+003C (<), U+0000 NULL, U+000D CR, or surrogate that isn't half of a pair.
pub fn raw_text_run<T: CodeUnit>(code_units: &[T]) -> Run {
    text_run(code_units, [b'<', 0, b'\r'])
}

pub const COMMENT_STOPS: [u8; 4] = [b'<', b'-', 0, b'\r'];

pub const fn quoted_attribute_value_stops(quote: u8) -> [u8; 4] {
    [quote, b'&', 0, b'\r']
}

/// The number of code units at the start of `code_units` that a quoted attribute value takes as they are, and whether
/// they are all ASCII: everything up to the first `quote`, U+0026 (&), U+0000 NULL, U+000D CR, or surrogate that isn't
/// half of a pair.
pub fn quoted_attribute_value_run<T: CodeUnit>(code_units: &[T], quote: u8) -> Run {
    text_run(code_units, quoted_attribute_value_stops(quote))
}

pub const UNQUOTED_ATTRIBUTE_VALUE_STOPS: [u8; 8] = [b'\t', b'\n', 0x0C, b' ', b'>', b'&', 0, b'\r'];

/// Like a quoted value, but whitespace and '>' end it. In particular a '/' before '>' is part of the value.
pub fn unquoted_attribute_value_run<T: CodeUnit>(code_units: &[T]) -> Run {
    text_run(code_units, UNQUOTED_ATTRIBUTE_VALUE_STOPS)
}

#[inline(always)]
fn text_run<T: CodeUnit, const N: usize>(code_units: &[T], stops: [u8; N]) -> Run {
    let mut length = 0;
    let mut seen_non_ascii = false;
    loop {
        length += find_first(&code_units[length..], stops, &mut seen_non_ascii);
        let Some(&[high, low]) = code_units.get(length..length + 2) else {
            break;
        };
        if !is_surrogate_pair(high.into(), low.into()) {
            break;
        }
        seen_non_ascii = true;
        length += 2;
    }
    Run {
        length,
        is_ascii: !seen_non_ascii,
    }
}

/// The number of code units before one of the stops or a surrogate. The tokenizer handles the next code point,
/// including a possible surrogate pair.
pub fn unchanged_run<T: CodeUnit, const N: usize>(code_units: &[T], stops: [u8; N]) -> usize {
    find_first(code_units, stops, &mut false)
}

/// Whether any code unit is something other than the ASCII whitespace the tree builder ignores for "frameset-ok".
pub fn contains_non_whitespace<T: CodeUnit>(code_units: &[T]) -> bool {
    code_units
        .iter()
        .any(|&code_unit| !matches!(code_unit.into(), 0x09 | 0x0A | 0x0C | 0x0D | 0x20))
}

#[inline(always)]
fn is_surrogate_pair(high: u16, low: u16) -> bool {
    (0xD800..=0xDBFF).contains(&high) && (0xDC00..=0xDFFF).contains(&low)
}

/// The offset of the last CR or LF, if any.
fn last_line_end<T: CodeUnit>(code_units: &[T]) -> Option<usize> {
    let (head, blocks) = code_units.as_rchunks::<BLOCK_SIZE>();
    for (index, block) in blocks.iter().enumerate().rev() {
        // SAFETY: Each block has exactly `BLOCK_SIZE` readable code units.
        let bytes = unsafe { T::load_block(block.as_ptr()) };
        let ends = block::positions(block::either(
            block::equal_to(bytes, b'\n'),
            block::equal_to(bytes, b'\r'),
        ));
        if ends != 0 {
            let last = ends.ilog2() / block::POSITION_STRIDE;
            return Some(head.len() + index * BLOCK_SIZE + last as usize);
        }
    }
    head.iter()
        .rposition(|&unit| unit == T::from(b'\n') || unit == T::from(b'\r'))
}

/// Counts line endings in a nonempty prefix ending in CR or LF.
fn count_line_ends<T: CodeUnit>(lines: &[T]) -> usize {
    // NB: The last code unit ends a line. Count every earlier LF and every CR not followed by LF.
    //     Use non-short-circuiting operators so the compiler can count a whole block at once.
    let ends_line =
        |first: T, second: T| (first == T::from(b'\n')) | ((first == T::from(b'\r')) & (second != T::from(b'\n')));

    // OPTIMIZATION: Look at the same input a code unit apart. This puts the two halves of each pair in the same
    //               lane of two blocks, even when the pair straddles a block boundary.
    let (first, first_tail) = lines[..lines.len() - 1].as_chunks::<CHUNK_SIZE>();
    let (second, second_tail) = lines[1..].as_chunks::<CHUNK_SIZE>();
    let mut count = 1;
    for (first, second) in first.iter().zip(second) {
        // NB: A chunk has fewer than 256 pairs, so the narrow counter the vector loop wants can't overflow.
        let mut in_chunk = 0u8;
        for i in 0..CHUNK_SIZE {
            in_chunk += u8::from(ends_line(first[i], second[i]));
        }
        count += usize::from(in_chunk);
    }
    for (&first, &second) in first_tail.iter().zip(second_tail) {
        count += usize::from(ends_line(first, second));
    }
    count
}

/// The source position the tokenizer is at after it consumes `code_units` from `position`.
///
/// A line ends at a U+000A LF, a U+000D CR, or the two together, and a column is a code point. `code_units` must
/// start and end between code points, and not between a CR and the LF it belongs with.
pub fn position_after<T: CodeUnit>(position: Position, code_units: &[T]) -> Position {
    let Some(last) = last_line_end(code_units) else {
        return Position {
            line: position.line,
            column: position.column + T::view(code_units).length_in_code_points() as u64,
        };
    };
    Position {
        line: position.line + count_line_ends(&code_units[..=last]) as u64,
        column: T::view(&code_units[last + 1..]).length_in_code_points() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_units(input: &str) -> Vec<u16> {
        input.encode_utf16().collect()
    }

    fn run(length: usize, is_ascii: bool) -> Run {
        Run { length, is_ascii }
    }

    #[test]
    fn data_runs_stop_at_markup_and_characters_the_tokenizer_changes() {
        assert_eq!(data_run(b"plain text" as &[u8]), run(10, true));
        assert_eq!(data_run(b"" as &[u8]), run(0, true));
        assert_eq!(data_run(b"a<b" as &[u8]), run(1, true));
        assert_eq!(data_run(b"a&b" as &[u8]), run(1, true));
        assert_eq!(data_run(b"a\0b" as &[u8]), run(1, true));
        assert_eq!(data_run(b"a\r\nb" as &[u8]), run(1, true));
        assert_eq!(data_run(b"caf\xe9\n<" as &[u8]), run(5, false));
        assert_eq!(data_run(b"caf<\xe9" as &[u8]), run(3, true));
    }

    #[test]
    fn raw_text_runs_go_on_past_ampersands() {
        assert_eq!(raw_text_run(b"a && b < c" as &[u8]), run(7, true));
        assert_eq!(raw_text_run(b"a && b\0" as &[u8]), run(6, true));
        assert_eq!(raw_text_run(b"a\r\n" as &[u8]), run(1, true));
        assert_eq!(raw_text_run(&code_units("a&\u{1f600}</")), run(4, false));
        assert_eq!(raw_text_run::<u16>(&[0x61, 0x26, 0xD83D]), run(2, true));
    }

    #[test]
    fn data_runs_find_stops_and_non_ascii_at_every_offset() {
        // Long enough to put a stop in every place of a block, in the part that is less than a block, and on the
        // seams.
        let length = BLOCK_SIZE * 5 + 7;
        for offset in 0..length {
            let mut input = vec![b'x'; length];
            input[offset] = b'<';
            assert_eq!(data_run(&input), run(offset, true));
            let mut wide: Vec<u16> = input.iter().copied().map(u16::from).collect();
            assert_eq!(data_run(&wide), run(offset, true));

            input[offset] = 0xe9;
            assert_eq!(data_run(&input), run(length, false));
            wide[offset] = 0x2014;
            assert_eq!(data_run(&wide), run(length, false));
        }
        assert_eq!(data_run(&vec![b'x'; length]), run(length, true));
    }

    /// Lengths of input on both sides of the ends of the first blocks.
    const LENGTHS_AROUND_BLOCK_ENDS: [usize; 9] = [0, 1, 15, 16, 17, 31, 32, 33, 48];

    #[test]
    fn data_runs_find_every_stop_at_every_offset_around_block_ends() {
        for length in LENGTHS_AROUND_BLOCK_ENDS {
            for stop in [b'<', b'&', 0, b'\r'] {
                for offset in 0..length {
                    let mut input = vec![b'x'; length];
                    input[offset] = stop;
                    let wide: Vec<u16> = input.iter().copied().map(u16::from).collect();
                    assert_eq!(data_run(&input), run(offset, true), "{length} {stop} {offset}");
                    assert_eq!(data_run(&wide), run(offset, true), "{length} {stop} {offset}");
                }
            }
            // A lone surrogate ends a run of wide code units wherever it is.
            for offset in 0..length {
                let mut wide = vec![u16::from(b'x'); length];
                wide[offset] = 0xD800;
                assert_eq!(data_run(&wide), run(offset, true), "{length} {offset}");
            }
        }
    }

    #[test]
    fn data_runs_see_non_ascii_before_the_stop_only() {
        for length in LENGTHS_AROUND_BLOCK_ENDS {
            for stop in 0..=length {
                for non_ascii in (0..length).filter(|&non_ascii| non_ascii != stop) {
                    let mut input = vec![b'x'; length];
                    if stop < length {
                        input[stop] = b'<';
                    }
                    let mut wide: Vec<u16> = input.iter().copied().map(u16::from).collect();
                    input[non_ascii] = 0xE9;
                    wide[non_ascii] = 0x2014;
                    let expected = run(stop, non_ascii > stop);
                    assert_eq!(data_run(&input), expected, "{length} {stop} {non_ascii}");
                    assert_eq!(data_run(&wide), expected, "{length} {stop} {non_ascii}");
                }
            }
        }
    }

    #[test]
    fn space_runs_end_at_the_first_other_code_unit() {
        for length in LENGTHS_AROUND_BLOCK_ENDS {
            for after in [None, Some(b'x'), Some(b'\n'), Some(b'\t'), Some(0xA0)] {
                let mut input = vec![b' '; length];
                input.extend(after);
                // NB: More spaces after the end of the run are not part of it.
                input.extend([b' '; 20]);
                let mut wide: Vec<u16> = input.iter().copied().map(u16::from).collect();
                let expected = if after.is_some() { length } else { input.len() };
                assert_eq!(space_run(&input), expected, "{length} {after:?}");
                assert_eq!(space_run(&wide), expected, "{length} {after:?}");
                if after.is_some() {
                    // A code unit whose low byte is a space is not one.
                    wide[length] = 0x0120;
                    assert_eq!(space_run(&wide), length, "{length}");
                }
            }
        }
    }

    #[test]
    fn data_runs_take_surrogate_pairs_but_not_lone_surrogates() {
        assert_eq!(data_run(&code_units("a\u{1f600}b\u{1f600}<")), run(6, false));
        assert_eq!(data_run::<u16>(&[0x61, 0xD83D]), run(1, true));
        assert_eq!(data_run::<u16>(&[0x61, 0xD83D, 0x62]), run(1, true));
        assert_eq!(data_run::<u16>(&[0x61, 0xDE00, 0xD83D]), run(1, true));
        assert_eq!(data_run::<u16>(&[0x61, 0xD83D, 0xDE00]), run(3, false));
    }

    #[test]
    fn attribute_value_runs_stop_at_the_quote_and_characters_the_tokenizer_changes() {
        let double_quoted = quoted_attribute_value_stops(b'"');
        let single_quoted = quoted_attribute_value_stops(b'\'');
        assert_eq!(unchanged_run(b"a b<c>'d\" e" as &[u8], double_quoted), 8);
        assert_eq!(unchanged_run(b"a b<c>'d\" e" as &[u8], single_quoted), 6);
        assert_eq!(unchanged_run(b"caf\xe9&amp;" as &[u8], double_quoted), 4);
        assert_eq!(unchanged_run(b"a\0" as &[u8], double_quoted), 1);
        assert_eq!(unchanged_run(b"a\r\n" as &[u8], double_quoted), 1);
        assert_eq!(unchanged_run(&code_units("a\u{2014}b\u{1f600}\""), double_quoted), 3);
        let length = BLOCK_SIZE * 5 + 7;
        for offset in 0..length {
            let mut input = vec![b'x'; length];
            input[offset] = b'"';
            assert_eq!(unchanged_run(&input, double_quoted), offset);
            assert_eq!(unchanged_run(&input, single_quoted), length);
        }
    }

    #[test]
    fn finds_non_whitespace() {
        assert!(!contains_non_whitespace(b" \t\n\x0c" as &[u8]));
        assert!(contains_non_whitespace(b" \t\n\x0c." as &[u8]));
        assert!(contains_non_whitespace(&code_units(" \u{a0}")));
    }

    fn position_after_all<T: CodeUnit>(code_units: &[T]) -> (u64, u64) {
        let position = position_after(Position { line: 3, column: 5 }, code_units);
        (position.line, position.column)
    }

    #[test]
    fn columns_count_code_points() {
        assert_eq!(position_after_all(b"" as &[u8]), (3, 5));
        assert_eq!(position_after_all(b"one" as &[u8]), (3, 8));
        assert_eq!(position_after_all(b"caf\xe9" as &[u8]), (3, 9));
        assert_eq!(position_after_all(&code_units("a\u{1f600}\u{e9}")), (3, 8));
        // A surrogate without its other half is a code point of its own.
        assert_eq!(position_after_all::<u16>(&[0xD83D, 0x61, 0xDE00]), (3, 8));
    }

    #[test]
    fn lines_end_at_line_feeds_and_carriage_returns() {
        assert_eq!(position_after_all(b"one\ntwo\nth" as &[u8]), (5, 2));
        assert_eq!(position_after_all(b"one\n" as &[u8]), (4, 0));
        assert_eq!(position_after_all(b"one\r\ntwo\rthree\n\rfour" as &[u8]), (7, 4));
        assert_eq!(position_after_all(b"\r\r\n\n" as &[u8]), (6, 0));
        assert_eq!(position_after_all(&code_units("\u{1f600}\na\u{1f600}\u{e9}")), (4, 3));
        let long = vec![b'\n'; CHUNK_SIZE * 9 + 5];
        assert_eq!(position_after_all(&long), (3 + (CHUNK_SIZE * 9 + 5) as u64, 0));
    }

    #[test]
    fn line_endings_and_surrogate_pairs_across_blocks() {
        let length = CHUNK_SIZE * 3 + 5;
        for offset in 0..length - 4 {
            let mut input = vec![b'x'; length];
            input[offset..offset + 4].copy_from_slice(b"\r\n\n\r");
            let expected = (6, (length - offset - 4) as u64);
            assert_eq!(position_after_all(&input), expected);

            // NB: U+010A and U+010D are not line endings even though their low bytes match.
            let mut wide = vec![0x010au16; length];
            wide[offset..offset + 4].copy_from_slice(&[0x0d, 0x0a, 0x0a, 0x0d]);
            wide[length - 1] = 0x010d;
            assert_eq!(position_after_all(&wide), expected);
            wide[offset..offset + 4].copy_from_slice(&[0xd83d, 0xde00, 0xd83d, 0xde00]);
            assert_eq!(position_after_all(&wide), (3, 5 + length as u64 - 2));
        }
    }
}
