/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Backtracking regex VM operating on ASCII or WTF-16 input.
//!
//! Executes the compiled matcher against an input string using an explicit
//! backtrack stack instead of recursion.
//!
//! Spec:
//! - <https://tc39.es/ecma262/#sec-pattern-semantics>
//! - <https://tc39.es/ecma262/#sec-regexpbuiltinexec>
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::bytecode::*;
use crate::literal_alternatives::ascii_characters_equal_to;
use ak::unicode_utils::{
    decode_utf16_surrogate_pair, encode_utf16_surrogate_pair, is_utf16_high_surrogate, is_utf16_low_surrogate,
};
use libregex_compiler::ast::{Atom, CharacterClassBody, CharacterClassRange, Pattern};

/// Maximum number of steps before aborting (prevents ReDoS).
const MATCH_LIMIT: u64 = 100_000_000;

/// How many steps a match runs between looks at the interrupt flag of its thread.
const INTERRUPT_POLL_INTERVAL: u64 = 1 << 20;

/// How many registers an instruction can write for one step.
const REGISTER_WRITES_PER_STEP: u64 = 16;

thread_local! {
    static INTERRUPT_FLAG: Cell<*const AtomicBool> = const { Cell::new(core::ptr::null()) };
}

/// Makes matches on this thread give up as if they reached their limit once `flag` is set. MATCH_LIMIT only limits one
/// start position, so without this a catastrophic pattern can keep going for as long as its input is long. `flag` may be
/// null, and otherwise must stay valid until it is replaced.
pub fn set_interrupt_flag_of_this_thread(flag: *const AtomicBool) {
    INTERRUPT_FLAG.set(flag);
}

fn is_interrupted() -> bool {
    let flag = INTERRUPT_FLAG.get();
    // SAFETY: The flag stays valid until it is replaced.
    !flag.is_null() && unsafe { &*flag }.load(Ordering::Relaxed)
}

/// Tri-state result from a single VM execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmResult {
    Match,
    NoMatch,
    LimitExceeded,
    /// Like LimitExceeded, but the search ends here instead of going on at the next start position.
    Interrupted,
}

pub trait Input: Copy {
    fn len(self) -> usize;
    fn code_unit(self, pos: usize) -> u16;

    #[inline(always)]
    fn find_in_class(self, start: usize, end: usize, ranges: &CharRanges, negated: bool) -> Option<usize> {
        (start..end).find(|&pos| ranges.contains(u32::from(self.code_unit(pos))) != negated)
    }

    /// The start and mask of a block of up to 16 code units containing the first match.
    #[inline(always)]
    fn find_block_in_class(self, start: usize, ranges: &CharRanges) -> Option<(usize, u16)> {
        let first = self.find_in_class(start, self.len(), ranges, false)?;
        Some((first, self.matches_in_class(first, ranges, false)))
    }

    /// Which of the 16 code units from `start` on match the class, with the first unit in the lowest bit.
    #[inline(always)]
    fn matches_in_class(self, start: usize, ranges: &CharRanges, negated: bool) -> u16 {
        (start..self.len().min(start + 16)).fold(0, |matches, pos| {
            matches | u16::from(ranges.contains(u32::from(self.code_unit(pos))) != negated) << (pos - start)
        })
    }

    #[inline(always)]
    fn is_empty(self) -> bool {
        self.len() == 0
    }

    #[inline(always)]
    fn find_code_unit(self, start: usize, end: usize, ch16: u16) -> Option<usize> {
        let mut pos = start;
        while pos < end {
            if self.code_unit(pos) == ch16 {
                return Some(pos);
            }
            pos += 1;
        }
        None
    }

    #[inline(always)]
    fn next_literal_start(self, start_pos: usize, ch16: u16) -> Option<usize> {
        self.find_code_unit(start_pos, self.len(), ch16)
    }

    #[inline(always)]
    fn matches_u16_at(self, pos: usize, needle: &[u16]) -> bool {
        if pos + needle.len() > self.len() {
            return false;
        }
        for (offset, expected) in needle.iter().enumerate() {
            if self.code_unit(pos + offset) != *expected {
                return false;
            }
        }
        true
    }

    #[inline(always)]
    fn ends_with_u16(self, suffix: &[u16]) -> bool {
        if suffix.len() > self.len() {
            return false;
        }
        self.matches_u16_at(self.len() - suffix.len(), suffix)
    }

    #[inline(always)]
    fn ranges_equal(self, left_start: usize, right_start: usize, len: usize) -> bool {
        if left_start + len > self.len() || right_start + len > self.len() {
            return false;
        }
        for offset in 0..len {
            if self.code_unit(left_start + offset) != self.code_unit(right_start + offset) {
                return false;
            }
        }
        true
    }
}

impl Input for &[u16] {
    #[inline(always)]
    fn len(self) -> usize {
        <[u16]>::len(self)
    }

    #[inline(always)]
    fn code_unit(self, pos: usize) -> u16 {
        self[pos]
    }

    #[inline(always)]
    fn find_in_class(self, start: usize, end: usize, ranges: &CharRanges, negated: bool) -> Option<usize> {
        ranges.find(self.get(start..end)?, negated).map(|pos| start + pos)
    }

    #[inline(always)]
    fn find_block_in_class(self, start: usize, ranges: &CharRanges) -> Option<(usize, u16)> {
        ranges
            .find_block(self.get(start..)?, false)
            .map(|(pos, mask)| (start + pos, mask))
    }

    #[inline(always)]
    fn matches_in_class(self, start: usize, ranges: &CharRanges, negated: bool) -> u16 {
        ranges.matches_at_start(&self[start..], negated)
    }

    #[inline(always)]
    fn find_code_unit(self, start: usize, end: usize, ch16: u16) -> Option<usize> {
        // OPTIMIZATION: Looking at all code units of a block before branching on them lets the compiler compare them with
        //               vector instructions.
        let units = self.get(start..end)?;
        let (blocks, _) = units.as_chunks::<16>();
        let blocks_without = blocks
            .iter()
            .take_while(|block| !block.iter().fold(false, |found, &unit| found | (unit == ch16)))
            .count();
        let skipped = blocks_without * 16;
        let offset = units[skipped..].iter().position(|&unit| unit == ch16)?;
        Some(start + skipped + offset)
    }

    #[inline(always)]
    fn matches_u16_at(self, pos: usize, needle: &[u16]) -> bool {
        self.get(pos..pos + needle.len()) == Some(needle)
    }

    #[inline(always)]
    fn ends_with_u16(self, suffix: &[u16]) -> bool {
        self.ends_with(suffix)
    }

    #[inline(always)]
    fn ranges_equal(self, left_start: usize, right_start: usize, len: usize) -> bool {
        self.get(left_start..left_start + len) == self.get(right_start..right_start + len)
    }
}

impl Input for &[u8] {
    #[inline(always)]
    fn len(self) -> usize {
        <[u8]>::len(self)
    }

    #[inline(always)]
    fn code_unit(self, pos: usize) -> u16 {
        self[pos] as u16
    }

    #[inline(always)]
    fn find_in_class(self, start: usize, end: usize, ranges: &CharRanges, negated: bool) -> Option<usize> {
        ranges.find(self.get(start..end)?, negated).map(|pos| start + pos)
    }

    #[inline(always)]
    fn find_block_in_class(self, start: usize, ranges: &CharRanges) -> Option<(usize, u16)> {
        ranges
            .find_block(self.get(start..)?, false)
            .map(|(pos, mask)| (start + pos, mask))
    }

    #[inline(always)]
    fn matches_in_class(self, start: usize, ranges: &CharRanges, negated: bool) -> u16 {
        ranges.matches_at_start(&self[start..], negated)
    }

    #[inline(always)]
    fn find_code_unit(self, start: usize, end: usize, ch16: u16) -> Option<usize> {
        let byte = u8::try_from(ch16).ok()?;
        let offset = memchr::memchr(byte, self.get(start..end)?)?;
        Some(start + offset)
    }

    #[inline(always)]
    fn matches_u16_at(self, pos: usize, needle: &[u16]) -> bool {
        let Some(slice) = self.get(pos..pos + needle.len()) else {
            return false;
        };
        for (actual, expected) in slice.iter().zip(needle.iter()) {
            if u8::try_from(*expected) != Ok(*actual) {
                return false;
            }
        }
        true
    }

    #[inline(always)]
    fn ends_with_u16(self, suffix: &[u16]) -> bool {
        if suffix.len() > self.len() {
            return false;
        }
        self.matches_u16_at(self.len() - suffix.len(), suffix)
    }
}

/// Where a match starts and ends, in code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchPair {
    pub start: usize,
    pub end: usize,
}

impl MatchPair {
    pub fn length(self) -> usize {
        self.end - self.start
    }

    /// Where the search for the next match starts, which is past an empty match.
    #[inline(always)]
    pub(crate) fn next_search_position(self) -> usize {
        if self.end == self.start { self.end + 1 } else { self.end }
    }
}

/// A search that reached its step limit, or that the interrupt flag of its thread stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitExceeded;

/// Where a find-all search puts its matches.
pub(crate) trait MatchSink {
    /// Takes a match, or returns false when it cannot, which ends the search.
    fn push(&mut self, found: MatchPair) -> bool;
}

/// A match with u32 offsets, which keeps a list of many matches small.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactMatchPair {
    start: u32,
    end: u32,
}

impl CompactMatchPair {
    pub fn start(self) -> usize {
        self.start as usize
    }

    pub fn end(self) -> usize {
        self.end as usize
    }

    pub fn length(self) -> usize {
        (self.end - self.start) as usize
    }
}

/// Why a find-all search stopped before it found every match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindAllError {
    LimitExceeded,
    OffsetOutOfRange,
}

/// The matches of a find-all search for callers that keep them, as compact pairs.
pub(crate) struct CompactMatchList<'a> {
    pub(crate) matches: &'a mut Vec<CompactMatchPair>,
    pub(crate) offsets_fit: bool,
}

impl MatchSink for CompactMatchList<'_> {
    fn push(&mut self, found: MatchPair) -> bool {
        let (Ok(start), Ok(end)) = (u32::try_from(found.start), u32::try_from(found.end)) else {
            self.offsets_fit = false;
            return false;
        };
        self.matches.push(CompactMatchPair { start, end });
        true
    }
}

impl From<bool> for VmResult {
    fn from(matched: bool) -> Self {
        if matched { Self::Match } else { Self::NoMatch }
    }
}

/// Writes `found`, a match without captures, into the capture buffer `out`.
#[inline(always)]
pub(crate) fn write_whole_match(found: Option<MatchPair>, out: &mut [i32]) -> VmResult {
    let Some(found) = found else {
        return VmResult::NoMatch;
    };
    // NB: A pattern without captures in its program can still have groups, like `(a){0}b`.
    out.fill(-1);
    if out.len() >= 2 {
        out[0] = found.start as i32;
        out[1] = found.end as i32;
    }
    VmResult::Match
}

/// Copy captures from VM registers to the output buffer.
#[inline(always)]
fn copy_captures_to_out(registers: &[i32], capture_count: u32, out: &mut [i32]) {
    let slots = (capture_count as usize + 1) * 2;
    let copy_len = slots.min(registers.len()).min(out.len());
    out[..copy_len].copy_from_slice(&registers[..copy_len]);
}

fn extract_trailing_literal(program: &Program, assert_end_pc: usize) -> Option<Vec<u16>> {
    let instructions = &program.instructions;
    let mut trailing_code_points = Vec::new();
    let mut suffix_start = assert_end_pc;
    let mut pc = assert_end_pc;

    while pc > 0 {
        let prev_pc = pc - 1;
        match &instructions[prev_pc] {
            Instruction::Char(cp) => {
                trailing_code_points.push(*cp);
                suffix_start = prev_pc;
                pc = prev_pc;
            }
            Instruction::Literal {
                first,
                rest_start,
                rest_len,
                ignore_case: false,
            } => {
                let rest = program.literal_rest(*rest_start, *rest_len);
                trailing_code_points.extend(rest.iter().rev().map(|&code_unit| u32::from(code_unit)));
                trailing_code_points.push(u32::from(*first));
                suffix_start = prev_pc;
                pc = prev_pc;
            }
            // Skip zero-width bookkeeping so suffixes after capture boundaries still count.
            Instruction::Save(_)
            | Instruction::ClearRegisters { .. }
            | Instruction::PopModifiers
            | Instruction::Nop => {
                suffix_start = prev_pc;
                pc = prev_pc;
            }
            _ => break,
        }
    }

    if trailing_code_points.is_empty() {
        return None;
    }
    if !suffix_has_linear_tail(instructions, suffix_start) {
        return None;
    }

    trailing_code_points.reverse();
    let mut suffix = Vec::new();
    for cp in trailing_code_points {
        append_code_point_wtf16(&mut suffix, cp)?;
    }
    Some(suffix)
}

/// The ASCII characters that can be last in the input if a match has to end with a character there, as a bitmap. Any other
/// character can be last too.
fn trailing_characters(program: &Program) -> Option<u128> {
    let instructions = &program.instructions;
    let [
        before_end @ ..,
        Instruction::AssertEnd { multiline: false },
        Instruction::Save(1),
        Instruction::Match,
    ] = instructions.as_slice()
    else {
        return None;
    };
    let last = before_end
        .iter()
        .rposition(|instruction| !matches!(instruction, Instruction::Save(_)))?;
    let matches_one_set = matches!(
        instructions[last],
        Instruction::Char(_)
            | Instruction::CharNoCase(..)
            | Instruction::CharClass { .. }
            | Instruction::BuiltinClass(_)
            | Instruction::UnicodeProperty(_)
            | Instruction::SimpleMatch(_)
            | Instruction::GreedyLoop { .. }
            | Instruction::LazyLoop(_)
    );
    if program.multiline || !matches_one_set || !suffix_has_linear_tail(instructions, last) {
        return None;
    }
    // NB: A loop that can be empty gives None here, as the match might not continue with a character.
    let characters = CharactersAt::instructions(program, vec![last], StartsAt::Elsewhere)?;
    let ascii = characters.iter().fold(0, |ascii, characters| ascii | characters.ascii);
    (ascii != u128::MAX).then_some(ascii)
}

fn suffix_has_linear_tail(instructions: &[Instruction], suffix_start: usize) -> bool {
    if suffix_start + 1 >= instructions.len() {
        return false;
    }

    let mut predecessor_count = vec![0usize; instructions.len()];
    let mut predecessor = vec![usize::MAX; instructions.len()];
    for (pc, instruction) in instructions.iter().enumerate() {
        for_each_successor(instruction, pc, instructions.len(), |successor| {
            predecessor_count[successor] += 1;
            if predecessor[successor] == usize::MAX {
                predecessor[successor] = pc;
            }
        });
    }

    for target in suffix_start + 1..instructions.len() {
        if predecessor_count[target] != 1 || predecessor[target] != target - 1 {
            return false;
        }
    }

    true
}

fn for_each_successor(instruction: &Instruction, pc: usize, instruction_count: usize, mut callback: impl FnMut(usize)) {
    match instruction {
        Instruction::Jump(target) => callback(*target as usize),
        Instruction::Split { prefer, other } => {
            callback(*prefer as usize);
            callback(*other as usize);
        }
        Instruction::RepeatCheck { body, .. } => {
            callback(*body as usize);
            if pc + 1 < instruction_count {
                callback(pc + 1);
            }
        }
        // Conservatively model lookarounds as flowing both into the body and
        // to the continuation after the assertion.
        Instruction::LookStart { end, .. } => {
            callback(*end as usize);
            if pc + 1 < instruction_count {
                callback(pc + 1);
            }
        }
        Instruction::Match | Instruction::Fail | Instruction::LookEnd => {}
        _ => {
            if pc + 1 < instruction_count {
                callback(pc + 1);
            }
        }
    }
}

#[inline(always)]
fn fails_trailing_text_hints<I: Input>(input: I, hints: &PatternHints) -> bool {
    if let Some(suffix) = hints.trailing_literal.as_deref()
        && !input.ends_with_u16(suffix)
    {
        return true;
    }
    hints.trailing_characters.is_some_and(|ascii| {
        input.is_empty() || {
            let last = input.code_unit(input.len() - 1);
            last < 0x80 && ascii & (1 << last) == 0
        }
    })
}

#[inline(always)]
fn contains_u16_from<I: Input>(input: I, start: usize, needle: &[u16]) -> bool {
    if needle.is_empty() {
        return true;
    }

    if needle.len() == 1 {
        return input.find_code_unit(start, input.len(), needle[0]).is_some();
    }

    if start + needle.len() > input.len() {
        return false;
    }

    let mut pos = start;
    let end = input.len() - needle.len() + 1;
    while pos < end {
        match input.find_code_unit(pos, end, needle[0]) {
            Some(candidate_pos) => pos = candidate_pos,
            None => return false,
        }
        if input.matches_u16_at(pos, needle) {
            return true;
        }
        pos += 1;
    }
    false
}

#[inline(always)]
pub(crate) fn fold_ascii_for_compare(ch: u16) -> u16 {
    match ch {
        0x41..=0x5A => ch + 32,
        _ => ch,
    }
}

/// The first position from `start` to `end` of an ASCII code unit that matches `needle` ignoring ASCII case.
#[inline(always)]
pub(crate) fn find_ascii_case_insensitive_code_unit<I: Input>(
    input: I,
    start: usize,
    end: usize,
    needle: u16,
) -> Option<usize> {
    let folded_needle = fold_ascii_for_compare(needle);
    (start..end).find(|&pos| {
        let code_unit = input.code_unit(pos);
        code_unit <= 0x7F && fold_ascii_for_compare(code_unit) == folded_needle
    })
}

#[inline(always)]
fn contains_ascii_case_insensitive_u16_from<I: Input>(input: I, start: usize, needle: &[u16]) -> bool {
    if needle.is_empty() {
        return true;
    }

    let needle_len = needle.len();
    if start + needle_len > input.len() {
        return false;
    }

    // OPTIMIZATION: A first code unit with only one case, like a <, is found by the input's search for one code unit,
    //               which is vectorized for Latin-1 input.
    let first_has_one_case = needle[0] <= 0x7F && !(needle[0] as u8).is_ascii_alphabetic();
    let mut pos = start;
    let end = input.len() - needle_len + 1;
    while pos < end {
        let candidate = if first_has_one_case {
            input.find_code_unit(pos, end, needle[0])
        } else {
            find_ascii_case_insensitive_code_unit(input, pos, end, needle[0])
        };
        let Some(found) = candidate else {
            return false;
        };
        pos = found;
        if matches_ascii_case_insensitive_u16_at(input, pos, needle) {
            return true;
        }
        pos += 1;
    }
    false
}

#[inline(always)]
pub(crate) fn matches_ascii_case_insensitive_u16_at<I: Input>(input: I, pos: usize, needle: &[u16]) -> bool {
    if pos + needle.len() > input.len() {
        return false;
    }
    for (offset, expected) in needle.iter().enumerate() {
        let actual = input.code_unit(pos + offset);
        if actual > 0x7F || fold_ascii_for_compare(actual) != fold_ascii_for_compare(*expected) {
            return false;
        }
    }
    true
}

#[inline(always)]
fn fails_hints_from<I: Input>(input: I, start: usize, hints: &PatternHints) -> bool {
    // NB: The start of the input settles most inputs of these patterns, without a search for the literal.
    if hints.matches_only_at_input_start() {
        return hints
            .input_start_characters
            .as_ref()
            .is_some_and(|start_characters| !start_characters.can_start_at(input, start));
    }
    missing_required_literal(input, start, hints)
}

#[inline(always)]
fn missing_required_literal<I: Input>(input: I, start: usize, hints: &PatternHints) -> bool {
    hints
        .required_literal
        .as_ref()
        .is_some_and(|literal| !literal.occurs_in(input, start))
}

impl RequiredLiteralHint {
    fn occurs_in<I: Input>(&self, input: I, start: usize) -> bool {
        if self.ascii_case_insensitive {
            contains_ascii_case_insensitive_u16_from(input, start, &self.literal)
        } else {
            contains_u16_from(input, start, &self.literal)
        }
    }
}

// Detect a leading input-start assertion even when it is wrapped in the
// non-consuming setup instructions emitted for captures or lookahead.
#[inline(always)]
fn leading_start_anchor_at(instructions: &[Instruction], pc: usize) -> Option<bool> {
    match instructions.get(pc)? {
        Instruction::AssertStart { multiline } => Some(*multiline),
        Instruction::Save(_)
        | Instruction::Nop
        | Instruction::ClearRegisters { .. }
        | Instruction::RepeatStart { .. }
        | Instruction::PushModifiers { .. } => leading_start_anchor_at(instructions, pc + 1),
        Instruction::LookStart {
            positive: true,
            forward: true,
            ..
        } => leading_start_anchor_at(instructions, pc + 1),
        _ => None,
    }
}

#[inline(always)]
fn first_char_matches<I: Input>(program: &Program, input: I, pos: usize, ch: u32, case_insensitive: bool) -> bool {
    if pos >= input.len() {
        return false;
    }

    let input_cp = if program.unicode
        && is_utf16_high_surrogate(input.code_unit(pos))
        && pos + 1 < input.len()
        && is_utf16_low_surrogate(input.code_unit(pos + 1))
    {
        decode_utf16_surrogate_pair(input.code_unit(pos), input.code_unit(pos + 1))
    } else {
        input.code_unit(pos) as u32
    };

    if case_insensitive {
        case_fold_eq(input_cp, ch, program.unicode)
    } else {
        input_cp == ch
    }
}

#[inline(always)]
fn first_filter_matches<I: Input>(program: &Program, input: I, pos: usize, filter: &SimpleMatch) -> bool {
    let cp = decode_code_point(program.unicode, input, pos);
    match filter {
        SimpleMatch::BuiltinClass(class) => match_builtin_class(cp, *class, program.ignore_case && program.unicode),
        SimpleMatch::CharClass { ranges, negated } => ranges.contains(cp) != *negated,
        SimpleMatch::AnyChar { dot_all } => *dot_all || !is_line_terminator(cp),
        SimpleMatch::Char(c) => cp == *c,
        SimpleMatch::CharNoCase(lo, _hi) => case_fold_eq(cp, *lo, program.unicode),
        SimpleMatch::UnicodeProperty(data) => data.matches(cp, false),
        SimpleMatch::Union(lhs, rhs) => {
            first_filter_matches(program, input, pos, lhs) || first_filter_matches(program, input, pos, rhs)
        }
        SimpleMatch::Not(matcher) => !first_filter_matches(program, input, pos, matcher),
    }
}

#[inline(always)]
fn next_candidate_start<I: Input>(program: &Program, input: I, hints: &PatternHints, mut pos: usize) -> Option<usize> {
    while pos <= input.len() {
        if pos == 0 {
            if let Some(start_characters) = &hints.input_start_characters
                && !start_characters.can_start_at(input, pos)
            {
                pos += 1;
                continue;
            }
        } else if let Some(start_characters) = &hints.start_characters {
            pos = start_characters.find(input, pos)?;
        }

        if program.unicode
            && pos > 0
            && pos < input.len()
            && is_utf16_low_surrogate(input.code_unit(pos))
            && is_utf16_high_surrogate(input.code_unit(pos - 1))
        {
            pos += 1;
            continue;
        }

        if hints.starts_with_anchor && pos != 0 && !is_line_terminator(input.code_unit(pos - 1) as u32) {
            pos += 1;
            continue;
        }

        if let Some((ch, case_insensitive)) = hints.first_char
            && !first_char_matches(program, input, pos, ch, case_insensitive)
        {
            if pos >= input.len() {
                return None;
            }
            pos += 1;
            continue;
        }

        if let Some(ref filter) = hints.first_filter {
            if pos >= input.len() {
                return None;
            }
            if !first_filter_matches(program, input, pos, filter) {
                pos += 1;
                continue;
            }
        }

        return Some(pos);
    }

    None
}

/// Execute the program, reusing a provided VmScratch to avoid per-call allocation.
pub fn execute_into_with_scratch<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    hints: &PatternHints,
    out: &mut [i32],
    scratch: &mut VmScratch,
) -> VmResult {
    if fails_trailing_text_hints(input, hints) {
        return VmResult::NoMatch;
    }
    if fails_hints_from(input, start_pos, hints) {
        return VmResult::NoMatch;
    }

    // Fast path for simple single-matcher patterns.
    // NB: Simple scans never hit the step limit (no backtracking).
    if let Some(ref scan) = hints.simple_scan {
        return write_whole_match(find_simple_scan(program, input, start_pos, scan), out);
    }
    if let Some(loop_to_end) = &hints.loop_to_end {
        return write_whole_match(loop_to_end.find(input, start_pos), out);
    }

    execute_into_impl(program, input, start_pos, hints, out, scratch)
}

/// Execute the program at exactly `start_pos`.
/// This is used for sticky regexes, which must not scan forward for later
/// match positions.
pub fn execute_anchored_into_with_scratch<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    hints: &PatternHints,
    out: &mut [i32],
    scratch: &mut VmScratch,
) -> VmResult {
    if fails_trailing_text_hints(input, hints) {
        return VmResult::NoMatch;
    }
    let mut vm = Vm::<_, false>::new(program, input, start_pos, scratch);
    let result = vm.run_at_single_position(hints);
    if result == VmResult::Match {
        copy_captures_to_out(vm.registers, program.capture_count, out);
    }
    result
}

/// Find the non-overlapping matches, pushing each to `sink` until it is full.
pub(crate) fn find_all_with_scratch<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    hints: &PatternHints,
    sink: &mut impl MatchSink,
    scratch: &mut VmScratch,
) -> Result<(), LimitExceeded> {
    if fails_trailing_text_hints(input, hints) {
        return Ok(());
    }
    if fails_hints_from(input, start_pos, hints) {
        return Ok(());
    }

    // Fast path for simple single-matcher patterns: use specialized scan.
    if let Some(ref scan) = hints.simple_scan {
        find_all_simple_scan(program, input, start_pos, scan, sink);
        return Ok(());
    }
    if let Some(loop_to_end) = &hints.loop_to_end {
        if let Some(found) = loop_to_end.find(input, start_pos) {
            sink.push(found);
        }
        return Ok(());
    }

    let mut vm = Vm::<_, false>::new(program, input, start_pos, scratch);

    // Anchored non-multiline: only try the requested start position.
    if hints.matches_only_at_input_start() {
        return match vm.run_at_single_position(hints) {
            VmResult::Match => {
                sink.push(vm.whole_match());
                Ok(())
            }
            VmResult::LimitExceeded | VmResult::Interrupted => Err(LimitExceeded),
            VmResult::NoMatch => Ok(()),
        };
    }

    if let Some(prefixes) = &hints.alternative_prefixes {
        return vm.find_all_from_candidates(start_pos, sink, |pos| prefixes.next_start(input, pos));
    }

    if let Some(ref start_hint) = hints.start_position_hint
        && !program.unicode
    {
        return vm.find_all_from_candidates(start_pos, sink, |pos| {
            Ok(next_literal_start_from_hint(input, pos, start_hint))
        });
    }

    // Fast path: non-unicode pattern starting with a literal character.
    if let Some((ch, false)) = hints.first_char
        && !program.unicode
        && ch <= 0xFFFF
    {
        let ch16 = ch as u16;
        return vm.find_all_from_candidates(start_pos, sink, |pos| Ok(input.next_literal_start(pos, ch16)));
    }

    // General loop.
    vm.find_all_from_candidates(start_pos, sink, |pos| {
        Ok(next_candidate_start(program, input, hints, pos))
    })
}

/// Find all matches for simple scan patterns (no VM needed).
fn find_all_simple_scan<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    scan: &SimpleScan,
    sink: &mut impl MatchSink,
) {
    match scan {
        SimpleScan::CodeUnitClass {
            ranges,
            negated,
            min,
            max,
        } => find_all_in_class(input, start_pos, ranges, *negated, *min, *max, sink),
        SimpleScan::Matcher { .. } => find_all_from(start_pos, input.len(), sink, |pos| {
            find_simple_scan(program, input, pos, scan)
        }),
    }
}

/// Pushes the matches of a greedy quantifier of a class to `sink` until it is full.
fn find_all_in_class<I: Input>(
    input: I,
    start_pos: usize,
    ranges: &CharRanges,
    negated: bool,
    min: u32,
    max: Option<u32>,
    sink: &mut impl MatchSink,
) {
    let min = min as usize;
    let max = max.map_or(usize::MAX, |max| max as usize);
    // Each match in a run of code units in the class takes as many as it can, and the next one starts after it. This
    // pushes the matches of a run that have at least `shortest` code units, and returns where the rest of the run
    // starts, or nothing where the sink is full.
    let mut push_matches_in_run = |mut start: usize, end: usize, shortest: usize| {
        while end - start >= shortest {
            let match_end = end.min(start.saturating_add(max));
            if !sink.push(MatchPair { start, end: match_end }) {
                return None;
            }
            start = match_end;
        }
        Some(start)
    };

    // NB: Most searches of many programs, like those for characters to escape, find nothing.
    let Some(first_match) = input.find_in_class(start_pos, input.len(), ranges, negated) else {
        return;
    };

    // OPTIMIZATION: Look up whole blocks of code units, and only stop where a run starts or ends.
    let mut run_start = None;
    for block_start in (first_match..input.len()).step_by(16) {
        let matches = input.matches_in_class(block_start, ranges, negated);
        // The code units that differ from the one before them in whether they match.
        let mut edges = matches ^ (matches << 1 | u16::from(run_start.is_some()));
        while edges != 0 {
            let edge = block_start + edges.trailing_zeros() as usize;
            edges &= edges - 1;
            match run_start.take() {
                None => run_start = Some(edge),
                Some(start) => {
                    if push_matches_in_run(start, edge, min).is_none() {
                        return;
                    }
                }
            }
        }
        // Matches of the maximum length are known before their run ends, so a sink that is full ends the search early.
        if let Some(start) = run_start {
            run_start = push_matches_in_run(start, block_start + 16, max);
            if run_start.is_none() {
                return;
            }
        }
    }
    if let Some(start) = run_start {
        push_matches_in_run(start, input.len(), min);
    }
}

/// Pushes the matches that `search` finds, from `start` on, to `sink` until it is full.
#[inline(always)]
pub(crate) fn find_all_from(
    start: usize,
    input_len: usize,
    sink: &mut impl MatchSink,
    search: impl Fn(usize) -> Option<MatchPair>,
) {
    let mut pos = start;
    while pos <= input_len
        && let Some(found) = search(pos)
        && sink.push(found)
    {
        pos = found.next_search_position();
    }
}

pub(crate) fn test_with_budget<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    hints: &PatternHints,
    scratch: &mut VmScratch,
    sticky: bool,
    budget: u64,
) -> (VmResult, u64) {
    if start_pos > input.len() {
        return (VmResult::NoMatch, 0);
    }
    let mut vm = Vm::<_, true>::new(program, input, start_pos, scratch);
    vm.set_search_budget(budget);
    // A hint can scan the whole input without a VM step. Visit each start in the VM so the budget covers that work.
    let mut pos = start_pos;
    loop {
        vm.reset(pos);
        let result = vm.run();
        if result != VmResult::NoMatch || sticky || hints.matches_only_at_input_start() || pos >= input.len() {
            return (result, vm.steps);
        }
        pos = vm.advance_one_char(pos);
    }
}

/// Keep the VM and its stack space out of the simple scans. Reuse a single VM for all starting positions.
fn execute_into_impl<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    hints: &PatternHints,
    out: &mut [i32],
    scratch: &mut VmScratch,
) -> VmResult {
    let mut vm = Vm::<_, false>::new(program, input, start_pos, scratch);

    // Anchored non-multiline: only try the requested start position.
    if hints.matches_only_at_input_start() {
        let result = vm.run_at_single_position(hints);
        if result == VmResult::Match {
            copy_captures_to_out(vm.registers, program.capture_count, out);
        }
        return result;
    }

    if let Some(prefixes) = &hints.alternative_prefixes {
        return vm.first_match_from_candidates(start_pos, out, |pos| prefixes.next_start(input, pos));
    }

    if let Some(ref start_hint) = hints.start_position_hint
        && !program.unicode
    {
        return vm.first_match_from_candidates(start_pos, out, |pos| {
            Ok(next_literal_start_from_hint(input, pos, start_hint))
        });
    }

    // Fast path: non-unicode pattern starting with a literal character.
    if let Some((ch, false)) = hints.first_char
        && !program.unicode
        && ch <= 0xFFFF
    {
        let ch16 = ch as u16;
        return vm.first_match_from_candidates(start_pos, out, |pos| Ok(input.next_literal_start(pos, ch16)));
    }

    if let Some(ref filter) = hints.first_filter
        && !program.unicode
        && !hints.starts_with_anchor
        && hints.first_char.is_none()
    {
        #[inline(always)]
        fn run_with_first_filter<I: Input, F: Fn(u16) -> bool>(
            vm: &mut Vm<'_, I, false>,
            input: I,
            start_pos: usize,
            out: &mut [i32],
            predicate: F,
        ) -> VmResult {
            vm.first_match_from_candidates(start_pos, out, |pos| {
                Ok((pos..input.len()).find(|&pos| predicate(input.code_unit(pos))))
            })
        }

        match filter {
            SimpleMatch::CharClass { ranges, negated } => {
                let negated = *negated;
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| {
                    ranges.contains(u32::from(cu)) != negated
                });
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::Whitespace) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| is_whitespace(u32::from(cu)));
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::NonWhitespace) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| !is_whitespace(u32::from(cu)));
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::Digit) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| is_digit(u32::from(cu)));
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::NonDigit) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| !is_digit(u32::from(cu)));
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::Word) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| is_word_char(u32::from(cu)));
            }
            SimpleMatch::BuiltinClass(BuiltinCharacterClass::NonWord) => {
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| !is_word_char(u32::from(cu)));
            }
            SimpleMatch::Char(c) => {
                let target = *c;
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| u32::from(cu) == target);
            }
            SimpleMatch::AnyChar { dot_all } => {
                let dot_all = *dot_all;
                return run_with_first_filter(&mut vm, input, start_pos, out, |cu| {
                    dot_all || !is_line_terminator(u32::from(cu))
                });
            }
            _ => {}
        }
    }

    vm.first_match_from_candidates(start_pos, out, |pos| {
        Ok(next_candidate_start(program, input, hints, pos))
    })
}

/// The first match of a simple scan from `start_pos`.
fn find_simple_scan<I: Input>(program: &Program, input: I, start_pos: usize, scan: &SimpleScan) -> Option<MatchPair> {
    match scan {
        SimpleScan::CodeUnitClass {
            ranges,
            negated,
            min,
            max,
        } => find_in_code_unit_class(input, start_pos, ranges, *negated, *min, *max),
        SimpleScan::Matcher { matcher, min, max } => {
            find_simple_greedy_scan(program, input, start_pos, matcher, *min, *max)
        }
    }
}

/// The first match of a greedy quantifier of a class.
fn find_in_code_unit_class<I: Input>(
    input: I,
    start_pos: usize,
    ranges: &CharRanges,
    negated: bool,
    min: u32,
    max: Option<u32>,
) -> Option<MatchPair> {
    // The first code unit in the class starts the run, and the first one outside it ends the run.
    // Limit the second search to what the quantifier can consume.
    let mut pos = start_pos;
    while let Some(start) = input.find_in_class(pos, input.len(), ranges, negated) {
        let limit = max.map_or(input.len(), |max| input.len().min(start.saturating_add(max as usize)));
        let end = input.find_in_class(start + 1, limit, ranges, !negated).unwrap_or(limit);
        if end - start >= min as usize {
            return Some(MatchPair { start, end });
        }
        // A run shorter than the minimum ended at a non-match or the end of the input.
        pos = end + 1;
    }
    None
}

/// Match a single code point against a SimpleMatch, respecting active modifiers.
#[inline(always)]
fn match_simple_with_modifiers(matcher: &SimpleMatch, cp: u32, modifiers: &ActiveModifiers) -> bool {
    match matcher {
        SimpleMatch::AnyChar { dot_all } => {
            let dot_all = *dot_all || modifiers.dot_all;
            dot_all || !is_line_terminator(cp)
        }
        SimpleMatch::Char(c) => {
            if modifiers.ignore_case {
                case_fold_eq(cp, *c, false)
            } else {
                cp == *c
            }
        }
        SimpleMatch::CharNoCase(lo, _hi) => case_fold_eq(cp, *lo, false),
        SimpleMatch::CharClass { ranges, negated } => {
            let in_class = match_char_class(cp, ranges, modifiers.ignore_case, false, false);
            in_class != *negated
        }
        SimpleMatch::BuiltinClass(class) => match_builtin_class(cp, *class, false),
        SimpleMatch::UnicodeProperty(data) => data.matches(cp, false),
        SimpleMatch::Union(lhs, rhs) => {
            match_simple_with_modifiers(lhs, cp, modifiers) || match_simple_with_modifiers(rhs, cp, modifiers)
        }
        SimpleMatch::Not(matcher) => !match_simple_with_modifiers(matcher, cp, modifiers),
    }
}

/// Match a single code point against a SimpleMatch.
#[inline(always)]
fn match_simple_match(matcher: &SimpleMatch, cp: u32) -> bool {
    match matcher {
        SimpleMatch::AnyChar { dot_all } => *dot_all || !is_line_terminator(cp),
        SimpleMatch::Char(c) => cp == *c,
        SimpleMatch::CharNoCase(c1, c2) => cp == *c1 || cp == *c2,
        SimpleMatch::CharClass { ranges, negated } => ranges.contains(cp) != *negated,
        SimpleMatch::BuiltinClass(class) => match_builtin_class(cp, *class, false),
        SimpleMatch::UnicodeProperty(data) => data.matches(cp, false),
        SimpleMatch::Union(lhs, rhs) => match_simple_match(lhs, cp) || match_simple_match(rhs, cp),
        SimpleMatch::Not(matcher) => !match_simple_match(matcher, cp),
    }
}

#[inline(always)]
fn match_simple_in_program(program: &Program, modifiers: &ActiveModifiers, cp: u32, matcher: &SimpleMatch) -> bool {
    let unicode_ignore_case = modifiers.ignore_case && program.unicode;
    match matcher {
        SimpleMatch::AnyChar { dot_all } => *dot_all || modifiers.dot_all || !is_line_terminator(cp),
        SimpleMatch::Char(c) => {
            if modifiers.ignore_case {
                case_fold_eq(cp, *c, program.unicode)
            } else {
                cp == *c
            }
        }
        SimpleMatch::CharNoCase(lo, _hi) => case_fold_eq(cp, *lo, program.unicode),
        SimpleMatch::CharClass { ranges, negated } => {
            match_char_class(cp, ranges, modifiers.ignore_case, program.unicode, program.unicode_sets) != *negated
        }
        SimpleMatch::BuiltinClass(class) => match_builtin_class(cp, *class, unicode_ignore_case),
        SimpleMatch::UnicodeProperty(data) => data.matches(cp, unicode_ignore_case),
        SimpleMatch::Union(lhs, rhs) => {
            match_simple_in_program(program, modifiers, cp, lhs) || match_simple_in_program(program, modifiers, cp, rhs)
        }
        SimpleMatch::Not(matcher) => !match_simple_in_program(program, modifiers, cp, matcher),
    }
}

/// The code point at a position and its length in code units, where only unicode mode decodes surrogate pairs.
#[inline(always)]
pub(crate) fn code_point_and_len<I: Input>(unicode: bool, input: I, pos: usize) -> (u32, usize) {
    let code_unit = input.code_unit(pos);
    if unicode
        && is_utf16_high_surrogate(code_unit)
        && pos + 1 < input.len()
        && let next_code_unit = input.code_unit(pos + 1)
        && is_utf16_low_surrogate(next_code_unit)
    {
        return (decode_utf16_surrogate_pair(code_unit, next_code_unit), 2);
    }
    (u32::from(code_unit), 1)
}

/// Decode a code point at a position, handling surrogate pairs in unicode mode.
#[inline(always)]
pub(crate) fn decode_code_point<I: Input>(unicode: bool, input: I, pos: usize) -> u32 {
    code_point_and_len(unicode, input, pos).0
}

/// Get the length (in code units) of a code point at a position.
#[inline(always)]
pub(crate) fn code_point_len<I: Input>(unicode: bool, input: I, pos: usize) -> usize {
    code_point_and_len(unicode, input, pos).1
}

/// Fast path for greedy quantifier patterns like \p{L}+.
/// Scans for the first position where the matcher matches, then greedily consumes.
fn find_simple_greedy_scan<I: Input>(
    program: &Program,
    input: I,
    start_pos: usize,
    matcher: &SimpleMatch,
    min: u32,
    max: Option<u32>,
) -> Option<MatchPair> {
    let mut pos = start_pos;
    while pos < input.len() {
        let (cp, length) = code_point_and_len(program.unicode, input, pos);
        if match_simple_match(matcher, cp) {
            let match_start = pos;
            // The first code point already matched. Simple scans only handle loops with min >= 1.
            let mut count = 1u32;
            let mut end = pos + length;
            while end < input.len() {
                if let Some(m) = max
                    && count >= m
                {
                    break;
                }
                let (cp, length) = code_point_and_len(program.unicode, input, end);
                if !match_simple_match(matcher, cp) {
                    break;
                }
                end += length;
                count += 1;
            }
            if count >= min {
                return Some(MatchPair {
                    start: match_start,
                    end,
                });
            }
            // Not enough matches, advance past this position.
            pos = end;
        } else {
            pos += length;
        }
    }
    None
}

/// Hints about the pattern structure for optimizing the starting position loop.
pub struct PatternHints {
    /// First literal character to filter on (char, is_case_insensitive).
    first_char: Option<(u32, bool)>,
    /// First instruction filter: skip positions where the first matcher can't match.
    first_filter: Option<SimpleMatch>,
    /// Leading alternatives that can only begin at position 0 or at one of a
    /// small set of literal code units.
    start_position_hint: Option<StartPositionHint>,
    /// Four required ASCII characters or classes at the start of each alternative.
    alternative_prefixes: Option<Box<AlternativePrefixes>>,
    /// The characters that a match can start with past the start of the input, if none of the hints above tells where a
    /// match can start.
    start_characters: Option<StartCharacters>,
    /// The characters that a match can start with at the start of the input, under the same condition, or if the pattern
    /// only matches there.
    input_start_characters: Option<StartCharacters>,
    /// Pattern starts with ^ (AssertStart) — only try at line starts (or input start).
    starts_with_anchor: bool,
    /// Whether the anchor is multiline (^ matches at line starts, not just input start).
    anchor_multiline: bool,
    /// Literal suffix immediately before a non-multiline end anchor.
    trailing_literal: Option<Vec<u16>>,
    /// The ASCII characters that the input can end with if a match has to end with a character at its end.
    trailing_characters: Option<u128>,
    /// The pattern is a single greedy loop up to the end of the input, like `\s+$`.
    loop_to_end: Option<LoopToEnd>,
    /// Literal substring that every match must contain.
    required_literal: Option<RequiredLiteralHint>,
    /// Simple pattern: just a single matcher (Save(0) + matcher + Save(1) + Match).
    /// Can be executed with a fast scan without the full VM.
    simple_scan: Option<SimpleScan>,
}

struct LoopToEnd {
    matcher: SimpleMatch,
    /// At least 1.
    min: usize,
}

impl LoopToEnd {
    fn from_program(program: &Program) -> Option<Self> {
        let [
            Instruction::Save(0),
            Instruction::GreedyLoop { index, .. },
            Instruction::AssertEnd { multiline: false },
            Instruction::Save(1),
            Instruction::Match,
        ] = program.instructions.as_slice()
        else {
            return None;
        };
        let simple_loop = program.simple_loop(*index);
        if program.unicode
            || program.ignore_case
            || program.multiline
            || simple_loop.min == 0
            || simple_loop.max.is_some()
        {
            return None;
        }
        // NB: The loop goes to the end in one step if it takes any character.
        if matches!(simple_loop.matcher, SimpleMatch::AnyChar { dot_all: true }) {
            return None;
        }
        Some(Self {
            matcher: simple_loop.matcher.clone(),
            min: simple_loop.min as usize,
        })
    }

    /// The only match from `start_pos` on.
    // OPTIMIZATION: Only the last run of matching characters reaches the end, so look for it from there, and not at each
    //               run on the way.
    fn find<I: Input>(&self, input: I, start_pos: usize) -> Option<MatchPair> {
        let end = input.len();
        let mut start = end;
        while start > start_pos && match_simple_match(&self.matcher, u32::from(input.code_unit(start - 1))) {
            start -= 1;
        }
        (end - start >= self.min).then_some(MatchPair { start, end })
    }
}

pub(crate) struct RequiredLiteralHint {
    pub literal: Vec<u16>,
    pub ascii_case_insensitive: bool,
}

struct StartPositionHint {
    includes_input_start: bool,
    /// The one or two literal code units.
    literals: CharRanges,
}

struct AlternativePrefixes {
    masks: [u16; 128],
}

impl AlternativePrefixes {
    fn from_pattern(pattern: &Pattern<'_>) -> Option<Box<Self>> {
        let flags = pattern.flags;
        let alternatives = pattern.disjunction.alternatives;
        if !flags.ignore_case
            || flags.sticky
            || flags.unicode
            || flags.unicode_sets
            || !(2..=4).contains(&alternatives.len())
        {
            return None;
        }
        let mut masks = [0u16; 128];
        for (index, alternative) in alternatives.iter().enumerate() {
            let prefix = alternative.terms.get(..4)?;
            for (offset, term) in prefix.iter().enumerate() {
                if term.quantifier.is_some() {
                    return None;
                }
                let bit = 1 << (4 * index + offset);
                let mut include = |code_point: u32| {
                    let byte = u8::try_from(code_point).ok().filter(u8::is_ascii)?;
                    masks[usize::from(byte.to_ascii_uppercase())] |= bit;
                    masks[usize::from(byte.to_ascii_lowercase())] |= bit;
                    Some(())
                };
                match term.atom {
                    Atom::Literal(code_point) => include(code_point)?,
                    Atom::CharacterClass(class) if !class.negated => {
                        let CharacterClassBody::Ranges(ranges) = class.body else {
                            return None;
                        };
                        for range in ranges {
                            let CharacterClassRange::Single(code_point) = range else {
                                return None;
                            };
                            include(*code_point)?;
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(Box::new(Self { masks }))
    }

    fn next_start<I: Input>(&self, input: I, start: usize) -> Result<Option<usize>, LimitExceeded> {
        let mut matched = 0u16;
        for pos in start..input.len() {
            if (pos + 1) % INTERRUPT_POLL_INTERVAL as usize == 0 && is_interrupted() {
                return Err(LimitExceeded);
            }
            // Masking to seven bits only adds candidates, which the VM rejects.
            let mask = self.masks[usize::from(input.code_unit(pos) & 0x7f)];
            matched = ((matched << 1) | 0x1111) & mask;
            if matched & 0x8888 != 0 {
                return Ok(Some(pos - 3));
            }
        }
        Ok(None)
    }
}

pub struct CodeUnitSearch<'a> {
    ranges: &'a CharRanges,
    negated: bool,
}

impl CodeUnitSearch<'_> {
    #[inline]
    pub fn find<I: Input>(&self, input: I, start: usize) -> Option<usize> {
        input.find_in_class(start, input.len(), self.ranges, self.negated)
    }
}

impl PatternHints {
    #[inline(always)]
    fn matches_only_at_input_start(&self) -> bool {
        self.starts_with_anchor && !self.anchor_multiline
    }

    #[inline]
    pub(crate) fn single_code_unit_search(&self) -> Option<CodeUnitSearch<'_>> {
        let SimpleScan::CodeUnitClass {
            ranges,
            negated,
            min: 1,
            max: Some(1),
        } = self.simple_scan.as_ref()?
        else {
            return None;
        };
        Some(CodeUnitSearch {
            ranges,
            negated: *negated,
        })
    }

    /// Not a part of `analyze_pattern()`, whose unit tests are not linked with the C++ LibUnicode that this calls.
    pub(crate) fn find_start_and_trailing_characters(&mut self, program: &Program) {
        self.trailing_characters = trailing_characters(program);
        if self.matches_only_at_input_start() {
            self.input_start_characters = StartCharacters::of(program, StartsAt::InputStart);
            return;
        }
        let has_start_hint = self.first_char.is_some()
            || self.first_filter.is_some()
            || self.start_position_hint.is_some()
            || self.alternative_prefixes.is_some()
            || self.starts_with_anchor;
        if !has_start_hint {
            self.start_characters = StartCharacters::of(program, StartsAt::Elsewhere);
            self.input_start_characters = StartCharacters::of(program, StartsAt::InputStart);
        }
    }
}

/// Where a match starts, or goes on, which tells whether `^` matches there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartsAt {
    InputStart,
    Elsewhere,
}

/// The ASCII characters that a match can start with, at the start of the input or elsewhere, as bitmaps. A match can
/// start with any other character too.
struct StartCharacters {
    ascii: u128,
    /// The ones that a match might not have a second character after. None if a match always has one, also after a
    /// character that is not ASCII.
    alone_ascii: Option<u128>,
    /// The ASCII characters that can come second in a match that starts with any of the others.
    second_ascii: u128,
}

impl StartCharacters {
    /// Returns None if a match might not start with a character, like an empty match or a lookaround, or if the
    /// characters rule nothing out.
    fn of(program: &Program, starts_at: StartsAt) -> Option<Self> {
        let mut characters = Self {
            ascii: 0,
            alone_ascii: None,
            second_ascii: 0,
        };
        let firsts = CharactersAt::instructions(program, vec![0], starts_at)?;
        // NB: Each of these walks the program again, so do not look past the first character of many alternatives.
        let looks_at_second = firsts.len() <= 16;
        for first in firsts {
            characters.ascii |= first.ascii;
            let second = looks_at_second
                .then(|| CharactersAt::instructions(program, first.next_instructions, StartsAt::Elsewhere))
                .flatten();
            match second {
                Some(second) => {
                    let second_ascii = second
                        .iter()
                        .fold(first.next_ascii, |ascii, second| ascii | second.ascii);
                    characters.second_ascii |= second_ascii;
                }
                None => *characters.alone_ascii.get_or_insert(0) |= first.ascii,
            }
        }
        let second_is_anything = characters.second_ascii == u128::MAX || characters.alone_ascii == Some(u128::MAX);
        (characters.ascii != u128::MAX || !second_is_anything).then_some(characters)
    }

    #[inline(always)]
    fn find<I: Input>(&self, input: I, start: usize) -> Option<usize> {
        (start..input.len()).find(|&pos| self.can_start_at(input, pos))
    }

    #[inline(always)]
    fn can_start_at<I: Input>(&self, input: I, pos: usize) -> bool {
        let is_in = |ascii: u128, pos| {
            pos < input.len() && {
                let code_unit = input.code_unit(pos);
                code_unit >= 0x80 || ascii & (1 << code_unit) != 0
            }
        };
        // NB: If the first character is a surrogate pair, its second half passes for any second character.
        is_in(self.ascii, pos)
            && (is_in(self.second_ascii, pos + 1) || self.alone_ascii.is_some_and(|ascii| is_in(ascii, pos)))
    }
}

/// What a match can continue with at an instruction that matches a character.
struct CharactersAt {
    /// The ASCII characters that it matches, as a bitmap.
    ascii: u128,
    /// The instructions that it can be at after that character.
    next_instructions: Vec<usize>,
    /// The ASCII characters that it can match after that character within the same instruction.
    next_ascii: u128,
}

impl CharactersAt {
    /// The instructions that match the next character of a match that goes on at the instructions `pending`, or None if
    /// the match might not continue with a character.
    fn instructions(program: &Program, mut pending: Vec<usize>, starts_at: StartsAt) -> Option<Vec<Self>> {
        let modifiers = ActiveModifiers::of_flags(program);
        let ascii_characters_where =
            |matches: &dyn Fn(u32) -> bool| (0..0x80).fold(0, |ascii, cp| ascii | u128::from(matches(cp)) << cp);
        let ascii_characters_of = |matcher: &SimpleMatch| {
            ascii_characters_where(&|cp| match_simple_in_program(program, &modifiers, cp, matcher))
        };

        let mut found = Vec::new();
        let mut is_visited = vec![false; program.instructions.len()];
        while let Some(pc) = pending.pop() {
            if core::mem::replace(is_visited.get_mut(pc)?, true) {
                continue;
            }
            let mut next_instructions = Vec::new();
            let mut next_ascii = 0;
            let ascii = match &program.instructions[pc] {
                Instruction::Save(_)
                | Instruction::ClearRegisters { .. }
                | Instruction::RepeatStart { .. }
                | Instruction::Nop => {
                    pending.push(pc + 1);
                    continue;
                }
                Instruction::Jump(target) => {
                    pending.push(*target as usize);
                    continue;
                }
                Instruction::Split { prefer, other } => {
                    pending.extend([*prefer as usize, *other as usize]);
                    continue;
                }
                Instruction::AssertStart { .. } if starts_at == StartsAt::InputStart => {
                    pending.push(pc + 1);
                    continue;
                }
                Instruction::AssertStart { multiline: false } if !modifiers.multiline => continue,
                Instruction::GreedyLoop { index, .. } | Instruction::LazyLoop(index) => {
                    let simple_loop = program.simple_loop(*index);
                    let ascii = ascii_characters_of(&simple_loop.matcher);
                    if simple_loop.min == 0 {
                        pending.push(pc + 1);
                    }
                    if simple_loop.min <= 1 {
                        next_instructions.push(pc + 1);
                    }
                    next_ascii = ascii;
                    ascii
                }
                Instruction::Literal {
                    first,
                    ignore_case,
                    rest_start,
                    rest_len,
                } => {
                    match program.literal_rest(*rest_start, *rest_len).first() {
                        Some(second) => next_ascii = ascii_characters_equal_to(u32::from(*second), *ignore_case),
                        None => next_instructions.push(pc + 1),
                    }
                    ascii_characters_equal_to(u32::from(*first), *ignore_case)
                }
                instruction => {
                    next_instructions.push(pc + 1);
                    match instruction {
                        Instruction::Char(character) => ascii_characters_equal_to(*character, false),
                        Instruction::CharNoCase(character, _) => ascii_characters_equal_to(*character, true),
                        Instruction::CharClass { class, negated } => {
                            let Program {
                                unicode, unicode_sets, ..
                            } = *program;
                            let ranges = program.class(*class);
                            ascii_characters_where(&|cp| {
                                match_char_class(cp, ranges, modifiers.ignore_case, unicode, unicode_sets) != *negated
                            })
                        }
                        Instruction::BuiltinClass(class) => ascii_characters_of(&SimpleMatch::BuiltinClass(*class)),
                        Instruction::UnicodeProperty(index) => {
                            let property = program.unicode_property(*index);
                            ascii_characters_where(&|cp| property.matches(cp, modifiers.ignore_case))
                        }
                        Instruction::SimpleMatch(index) => ascii_characters_of(program.matcher(*index)),
                        _ => return None,
                    }
                }
            };
            found.push(Self {
                ascii,
                next_instructions,
                next_ascii,
            });
        }
        Some(found)
    }
}

/// A pattern that is just a greedy quantifier of a simple matcher (e.g., [a-z], \s+, .{2,4}), which can be scanned
/// without the full VM. It takes at least one character.
enum SimpleScan {
    /// Without the u and v flags, every code unit is a character of its own, and most matchers are a class of them.
    CodeUnitClass {
        ranges: CharRanges,
        negated: bool,
        min: u32,
        max: Option<u32>,
    },
    Matcher {
        matcher: SimpleMatch,
        min: u32,
        max: Option<u32>,
    },
}

impl SimpleScan {
    fn new(program: &Program, matcher: SimpleMatch, min: u32, max: Option<u32>) -> Self {
        debug_assert!(min >= 1 && !program.ignore_case);
        let class_of = |ranges: &[(u32, u32)]| {
            let ranges = ranges.iter().map(|&(start, end)| CharRange { start, end });
            CharRanges::new(ranges.collect())
        };
        let (ranges, negated) = match matcher {
            _ if program.unicode => return Self::Matcher { matcher, min, max },
            SimpleMatch::CharClass { ranges, negated } => (ranges, negated),
            SimpleMatch::BuiltinClass(class) => (CharRanges::of_builtin_class(class), false),
            SimpleMatch::Char(c) => (class_of(&[(c, c)]), false),
            // The line terminators, see is_line_terminator().
            SimpleMatch::AnyChar { dot_all: false } => {
                (class_of(&[(0x0A, 0x0A), (0x0D, 0x0D), (0x2028, 0x2029)]), true)
            }
            matcher => return Self::Matcher { matcher, min, max },
        };
        Self::CodeUnitClass {
            ranges,
            negated,
            min,
            max,
        }
    }
}

/// Find a common first character across all alternatives in a Split chain.
/// Returns Some((char, case_insensitive)) if all branches start with the same character.
fn find_common_first_char(program: &Program, start: u32) -> Option<(u32, bool)> {
    let instructions = &program.instructions;
    let mut common: Option<(u32, bool)> = None;
    let mut pc = start as usize;
    loop {
        if pc >= instructions.len() {
            return None;
        }
        match &instructions[pc] {
            Instruction::Split { prefer, other } => {
                // Check the preferred branch's first char instruction.
                let prefer_char = first_char_at(program, *prefer as usize)?;
                match common {
                    None => common = Some(prefer_char),
                    Some(c) if c.0 == prefer_char.0 => {}
                    _ => return None,
                }
                // Follow the other branch (which may be another Split or a final alternative).
                pc = *other as usize;
            }
            // The last alternative in the chain (no more Splits).
            _ => {
                let last_char = first_char_at(program, pc)?;
                match common {
                    None => return Some(last_char),
                    Some(c) if c.0 == last_char.0 => return common,
                    _ => return None,
                }
            }
        }
    }
}

/// Get the first character-matching instruction at a given position.
pub(crate) fn first_char_at(program: &Program, pc: usize) -> Option<(u32, bool)> {
    match program.instructions.get(pc)? {
        Instruction::Char(c) => Some((*c, false)),
        Instruction::CharNoCase(c, _) => Some((*c, true)),
        Instruction::Literal { first, ignore_case, .. } => Some((u32::from(*first), *ignore_case)),
        // Skip Save instructions (capture group starts) to find the actual char.
        Instruction::Save(_) => first_char_at(program, pc + 1),
        _ => None,
    }
}

enum LeadingAlternativeStart {
    InputStart,
    LiteralCodeUnit(u16),
}

fn leading_alternative_start_at(program: &Program, pc: usize) -> Option<LeadingAlternativeStart> {
    match program.instructions.get(pc)? {
        Instruction::AssertStart { multiline: false } => Some(LeadingAlternativeStart::InputStart),
        Instruction::Char(c) if *c <= 0xFFFF => Some(LeadingAlternativeStart::LiteralCodeUnit(*c as u16)),
        Instruction::Literal {
            first,
            ignore_case: false,
            ..
        } => Some(LeadingAlternativeStart::LiteralCodeUnit(*first)),
        Instruction::Save(_) | Instruction::Nop => leading_alternative_start_at(program, pc + 1),
        _ => None,
    }
}

fn analyze_start_position_hint(program: &Program, start: usize) -> Option<StartPositionHint> {
    let instructions = &program.instructions;
    let Instruction::Split { .. } = instructions.get(start)? else {
        return None;
    };

    let mut includes_input_start = false;
    let mut literals = Vec::new();
    let mut add_start = |start| match start {
        LeadingAlternativeStart::InputStart => includes_input_start = true,
        LeadingAlternativeStart::LiteralCodeUnit(ch) => literals.push(CharRange {
            start: u32::from(ch),
            end: u32::from(ch),
        }),
    };
    let mut pc = start;

    loop {
        match instructions.get(pc)? {
            Instruction::Split { prefer, other } => {
                add_start(leading_alternative_start_at(program, *prefer as usize)?);
                pc = *other as usize;
            }
            _ => {
                add_start(leading_alternative_start_at(program, pc)?);
                break;
            }
        }
    }

    // Limit the set to two literals so each candidate needs at most two comparisons.
    literals.sort_unstable_by_key(|literal| literal.start);
    literals.dedup();
    (1..=2).contains(&literals.len()).then(|| StartPositionHint {
        includes_input_start,
        literals: CharRanges::new(literals),
    })
}

#[inline(always)]
fn next_literal_start_from_hint<I: Input>(input: I, start: usize, hint: &StartPositionHint) -> Option<usize> {
    if hint.includes_input_start && start == 0 {
        return Some(0);
    }

    // Scan once for any of the literals. Searching the remaining suffix separately
    // for each literal would repeatedly rescan it when one literal is absent.
    match &hint.literals[..] {
        [literal] => input.next_literal_start(start, literal.start as u16),
        _ => input.find_in_class(start, input.len(), &hint.literals, false),
    }
}

/// Analyze the program to extract optimization hints.
pub(crate) fn analyze_pattern(
    program: &Program,
    ast_required_literal: Option<RequiredLiteralHint>,
    vm_pattern: Option<&Pattern<'_>>,
) -> PatternHints {
    // Pattern typically starts with Save(0), then the first real instruction.
    let mut skip = if matches!(program.instructions.first(), Some(Instruction::Save(0))) {
        1
    } else {
        0
    };
    // A counted loop starts with bookkeeping, and its body comes right after.
    while matches!(
        program.instructions.get(skip),
        Some(Instruction::RepeatStart { .. } | Instruction::ClearRegisters { .. })
    ) {
        skip += 1;
    }
    let first_inst = program.instructions.get(skip);

    // Determine the first "character-matching" instruction for start-position filtering.
    // If the first instruction is an assertion (\b, \B), look past it to the next instruction.
    let (filter_inst, filter_offset) = match first_inst {
        Some(Instruction::AssertWordBoundary | Instruction::AssertNonWordBoundary) => {
            (program.instructions.get(skip + 1), skip + 1)
        }
        _ => (first_inst, skip),
    };

    let first_char = match filter_inst {
        Some(Instruction::Char(_) | Instruction::CharNoCase(..) | Instruction::Literal { .. }) => {
            first_char_at(program, filter_offset)
        }
        // For disjunctions (Split chains), find the common first character
        // across all alternatives. E.g., /<script|<style|<link/ all start with '<'.
        Some(Instruction::Split { .. }) => find_common_first_char(program, filter_offset as u32),
        _ => None,
    };

    // Extract a filter for the first matching instruction.
    // This allows skipping positions in the start-position loop.
    // Don't use filters for case-insensitive patterns (case folding complicates filtering).
    let first_filter = if first_char.is_none() && !program.ignore_case {
        match filter_inst {
            Some(Instruction::BuiltinClass(class)) => Some(SimpleMatch::BuiltinClass(*class)),
            Some(Instruction::CharClass { class, negated }) => Some(SimpleMatch::CharClass {
                ranges: program.class(*class).clone(),
                negated: *negated,
            }),
            Some(Instruction::GreedyLoop { index, .. }) if program.simple_loop(*index).min >= 1 => {
                Some(program.simple_loop(*index).matcher.clone())
            }
            _ => None,
        }
    } else {
        None
    };

    let start_position_hint = if !program.unicode {
        analyze_start_position_hint(program, filter_offset)
    } else {
        None
    };

    let (starts_with_anchor, anchor_multiline) = match leading_start_anchor_at(&program.instructions, skip) {
        Some(multiline) => (true, multiline || program.multiline),
        _ => (false, false),
    };

    let trailing_literal = match program.instructions.as_slice() {
        [
            ..,
            Instruction::AssertEnd { multiline },
            Instruction::Save(1),
            Instruction::Match,
        ] if !(program.ignore_case || *multiline || program.multiline) => {
            extract_trailing_literal(program, program.instructions.len() - 3)
        }
        _ => None,
    };

    let required_literal = pick_more_selective_required_literal(
        ast_required_literal,
        match program.instructions.as_slice() {
            [.., Instruction::Save(1), Instruction::Match] if !program.ignore_case => {
                extract_trailing_literal(program, program.instructions.len() - 2).map(|literal| RequiredLiteralHint {
                    literal,
                    ascii_case_insensitive: false,
                })
            }
            [
                ..,
                Instruction::AssertEnd { .. },
                Instruction::Save(1),
                Instruction::Match,
            ] if !program.ignore_case => {
                extract_trailing_literal(program, program.instructions.len() - 3).map(|literal| RequiredLiteralHint {
                    literal,
                    ascii_case_insensitive: false,
                })
            }
            _ => None,
        },
    );

    // Detect simple patterns: Save(0) + single_matcher + Save(1) + Match
    let simple_scan = match program.instructions.as_slice() {
        [
            Instruction::Save(0),
            instruction,
            Instruction::Save(1),
            Instruction::Match,
        ] if !program.ignore_case => {
            let single = |matcher| Some(SimpleScan::new(program, matcher, 1, Some(1)));
            match instruction {
                Instruction::CharClass { class, negated } => single(SimpleMatch::CharClass {
                    ranges: program.class(*class).clone(),
                    negated: *negated,
                }),
                Instruction::BuiltinClass(class) => single(SimpleMatch::BuiltinClass(*class)),
                Instruction::Char(c) => single(SimpleMatch::Char(*c)),
                // GreedyLoop of a simple matcher: e.g., \s+, \d+, .+
                // Only when min >= 1 (min=0 means every position matches, complicating the scan).
                Instruction::GreedyLoop { index, .. } if program.simple_loop(*index).min >= 1 => {
                    let simple_loop = program.simple_loop(*index);
                    Some(SimpleScan::new(
                        program,
                        simple_loop.matcher.clone(),
                        simple_loop.min,
                        simple_loop.max,
                    ))
                }
                _ => None,
            }
        }
        _ => None,
    };

    PatternHints {
        first_char,
        first_filter,
        start_position_hint,
        alternative_prefixes: vm_pattern.and_then(AlternativePrefixes::from_pattern),
        start_characters: None,
        input_start_characters: None,
        starts_with_anchor,
        anchor_multiline,
        trailing_literal,
        trailing_characters: None,
        loop_to_end: LoopToEnd::from_program(program),
        required_literal,
        simple_scan,
    }
}

fn pick_more_selective_required_literal(
    lhs: Option<RequiredLiteralHint>,
    rhs: Option<RequiredLiteralHint>,
) -> Option<RequiredLiteralHint> {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => {
            if rhs.literal.len() > lhs.literal.len()
                || (rhs.literal.len() == lhs.literal.len() && !rhs.ascii_case_insensitive && lhs.ascii_case_insensitive)
            {
                Some(rhs)
            } else {
                Some(lhs)
            }
        }
        (Some(hint), None) | (None, Some(hint)) => Some(hint),
        (None, None) => None,
    }
}

/// Saved state for backtracking.
#[derive(Clone)]
enum SavedState {
    /// Normal backtrack state with full register snapshot.
    Normal {
        pc: u32,
        pos: usize,
        trail_len: usize,
        modifiers: ActiveModifiers,
        /// The length of the modifier trail when the state was saved.
        modifier_trail_len: usize,
    },
    /// Greedy loop backtrack: give up one character at a time from the right.
    /// Restores the registers because later failed alternatives may have
    /// mutated captures before we revisit the loop choice point.
    Greedy {
        pc: u32,
        /// Starting position of the greedy consumption.
        start_pos: usize,
        /// Current right edge (position after last consumed char).
        current_pos: usize,
        trail_len: usize,
        /// Minimum number of chars that must be kept.
        min: u32,
        /// Whether this greedy loop was executing in backward mode (lookbehind).
        backward: bool,
        modifiers: ActiveModifiers,
        /// The length of the modifier trail when the state was saved.
        modifier_trail_len: usize,
    },
    /// Lazy loop backtrack: try consuming one more character.
    /// Restores the registers because later failed alternatives may have
    /// mutated captures before we revisit the loop choice point.
    Lazy {
        pc: u32,
        /// Position to try consuming from next.
        pos: usize,
        trail_len: usize,
        /// Maximum total matches allowed.
        max: Option<u32>,
        /// Number of matches consumed so far.
        consumed: u32,
        modifiers: ActiveModifiers,
        /// The length of the modifier trail when the state was saved.
        modifier_trail_len: usize,
    },
}

/// The value a register had before a write, which backtracking to a state saved before that write restores.
#[derive(Clone, Copy)]
struct RegisterUndo {
    register: u32,
    value: i32,
}

/// A change to the modifier stack, which backtracking to a state saved before it undoes.
#[derive(Clone, Copy)]
enum ModifierUndo {
    Pushed,
    Popped(ActiveModifiers),
}

/// Active modifier flags during execution.
#[derive(Clone, Copy)]
struct ActiveModifiers {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
}

impl ActiveModifiers {
    #[inline(always)]
    fn of_flags(program: &Program) -> Self {
        Self {
            ignore_case: program.ignore_case,
            multiline: program.multiline,
            dot_all: program.dot_all,
        }
    }
}

/// Reusable scratch space for the VM. Cached in the Regex struct to avoid
/// per-call allocation of registers, backtrack stack, and register pool.
#[derive(Default)]
pub struct VmScratch {
    registers: Vec<i32>,
    backtrack_stack: Vec<SavedState>,
    register_trail: Vec<RegisterUndo>,
    modifier_stack: Vec<ActiveModifiers>,
    modifier_trail: Vec<ModifierUndo>,
}

impl VmScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

struct Vm<'a, I: Input, const BUDGETED: bool> {
    program: &'a Program,
    input: I,
    pc: u32,
    pos: usize,
    registers: &'a mut Vec<i32>,
    backtrack_stack: &'a mut Vec<SavedState>,
    /// The old values of the registers written so far, most recent last. A saved state records the length of this
    /// trail, and backtracking to it undoes the writes after that point, so saving a state costs nothing per register.
    register_trail: &'a mut Vec<RegisterUndo>,
    /// The steps so far, across all start positions.
    steps: u64,
    search_limit: u64,
    /// Where the steps reach MATCH_LIMIT for the current start position.
    step_limit: u64,
    /// Where the steps next look at the interrupt flag.
    next_interrupt_poll: u64,
    /// The sooner of the two above, so that a step has one comparison to make.
    next_checkpoint: u64,
    modifiers: ActiveModifiers,
    modifier_stack: &'a mut Vec<ActiveModifiers>,
    /// The changes to the modifier stack so far, most recent last. A saved state records the length of this trail, and
    /// backtracking to it undoes the changes after that point, which may have popped entries the state still needs.
    modifier_trail: &'a mut Vec<ModifierUndo>,
    /// True when executing a lookbehind body (characters consumed right-to-left).
    backward: bool,
    /// Backtrack floor: prevents backtracking past this depth during lookaround bodies.
    bt_floor: usize,
    /// Active lookarounds need undo entries even when there are no pending backtrack states.
    lookaround_depth: usize,
}

impl<'a, I: Input, const BUDGETED: bool> Vm<'a, I, BUDGETED> {
    /// Makes a VM that `reset()` has to prepare before each run, as the scratch still holds what the last match left.
    fn new(program: &'a Program, input: I, start_pos: usize, scratch: &'a mut VmScratch) -> Self {
        scratch.registers.resize(program.register_count as usize, -1);
        Self {
            program,
            input,
            pc: 0,
            pos: start_pos,
            registers: &mut scratch.registers,
            backtrack_stack: &mut scratch.backtrack_stack,
            register_trail: &mut scratch.register_trail,
            steps: 0,
            search_limit: u64::MAX,
            step_limit: MATCH_LIMIT,
            next_interrupt_poll: INTERRUPT_POLL_INTERVAL,
            next_checkpoint: INTERRUPT_POLL_INTERVAL.min(MATCH_LIMIT),
            modifiers: ActiveModifiers::of_flags(program),
            modifier_stack: &mut scratch.modifier_stack,
            modifier_trail: &mut scratch.modifier_trail,
            backward: false,
            bt_floor: 0,
            lookaround_depth: 0,
        }
    }

    #[inline(always)]
    fn input_len(&self) -> usize {
        self.input.len()
    }

    #[inline(always)]
    fn input_code_unit(&self, pos: usize) -> u16 {
        self.input.code_unit(pos)
    }

    /// Reset VM state for a new match attempt at the given position.
    /// Reuses existing allocations.
    #[inline(always)]
    fn reset(&mut self, pos: usize) {
        self.pc = 0;
        self.pos = pos;
        self.registers.fill(-1);
        self.backtrack_stack.clear();
        self.register_trail.clear();
        self.step_limit = self.steps + MATCH_LIMIT;
        self.next_checkpoint = self.next_interrupt_poll.min(self.step_limit);
        self.modifiers = ActiveModifiers::of_flags(self.program);
        self.modifier_stack.clear();
        self.modifier_trail.clear();
        self.backward = false;
        self.bt_floor = 0;
        self.lookaround_depth = 0;
    }

    fn set_search_budget(&mut self, budget: u64) {
        self.search_limit = budget;
        self.next_interrupt_poll = self.next_interrupt_poll.min(budget);
        self.next_checkpoint = self.next_checkpoint.min(budget);
    }

    /// Decides how a match goes on at `next_checkpoint`: it does not if the result says so.
    #[cold]
    fn reach_checkpoint(&mut self) -> Option<VmResult> {
        if BUDGETED && self.steps >= self.search_limit {
            return Some(VmResult::Interrupted);
        }
        if self.steps >= self.step_limit {
            return Some(VmResult::LimitExceeded);
        }
        if is_interrupted() {
            return Some(VmResult::Interrupted);
        }
        self.next_interrupt_poll = self.steps + INTERRUPT_POLL_INTERVAL;
        if BUDGETED {
            self.next_interrupt_poll = self.next_interrupt_poll.min(self.search_limit);
        }
        self.next_checkpoint = self.next_interrupt_poll.min(self.step_limit);
        None
    }

    fn run_at_single_position(&mut self, hints: &PatternHints) -> VmResult {
        let start = self.pos;
        self.reset(start);
        if hints.required_literal.is_none() {
            return self.run();
        }

        // A single pass through the instructions can settle a prefix mismatch without searching the rest of the input.
        // Keep the literal check for patterns that would otherwise spend their match budget backtracking.
        // NB: A literal costs a step for each of its code units, so the pass gets a step for each code unit of the
        //     literals after their first too.
        let single_pass_steps = self.program.instructions.len() as u64 + self.program.literals.len() as u64;
        self.step_limit = self.step_limit.min(single_pass_steps + 1);
        self.next_checkpoint = self.next_interrupt_poll.min(self.step_limit);
        let result = self.run();
        if result != VmResult::LimitExceeded {
            return result;
        }
        if missing_required_literal(self.input, start, hints) {
            return VmResult::NoMatch;
        }
        self.reset(start);
        self.run()
    }

    /// The whole match, after a run that matched.
    #[inline(always)]
    fn whole_match(&self) -> MatchPair {
        MatchPair {
            start: self.registers[0] as usize,
            end: self.registers[1] as usize,
        }
    }

    /// The first match from the start positions that `next_candidate` gives, from `pos` on, with its captures in `out`.
    #[inline(always)]
    fn first_match_from_candidates(
        &mut self,
        mut pos: usize,
        out: &mut [i32],
        next_candidate: impl Fn(usize) -> Result<Option<usize>, LimitExceeded>,
    ) -> VmResult {
        let mut hit_limit = false;
        loop {
            let candidate_pos = match next_candidate(pos) {
                Ok(Some(candidate)) => candidate,
                Ok(None) => break,
                Err(LimitExceeded) => return VmResult::Interrupted,
            };
            self.reset(candidate_pos);
            match self.run() {
                VmResult::Match => {
                    copy_captures_to_out(self.registers, self.program.capture_count, out);
                    return VmResult::Match;
                }
                VmResult::LimitExceeded => hit_limit = true,
                VmResult::Interrupted => return VmResult::Interrupted,
                VmResult::NoMatch => {}
            }
            pos = candidate_pos + 1;
        }
        if hit_limit {
            VmResult::LimitExceeded
        } else {
            VmResult::NoMatch
        }
    }

    /// Appends the matches from the start positions that `next_candidate` gives, from `pos` on.
    #[inline(always)]
    fn find_all_from_candidates(
        &mut self,
        mut pos: usize,
        sink: &mut impl MatchSink,
        next_candidate: impl Fn(usize) -> Result<Option<usize>, LimitExceeded>,
    ) -> Result<(), LimitExceeded> {
        while let Some(candidate_pos) = next_candidate(pos)? {
            self.reset(candidate_pos);
            match self.run() {
                VmResult::Match => {
                    let found = self.whole_match();
                    if !sink.push(found) {
                        break;
                    }
                    pos = found.next_search_position();
                }
                VmResult::LimitExceeded | VmResult::Interrupted => return Err(LimitExceeded),
                VmResult::NoMatch => pos = candidate_pos + 1,
            }
        }
        Ok(())
    }

    #[inline(always)]
    fn run(&mut self) -> VmResult {
        let result = if !self.program.unicode && !self.backward {
            self.run_loop::<true>()
        } else {
            self.run_loop::<false>()
        };
        // A backreference that used up the budget can end the match before the next step checks it.
        if BUDGETED && result == VmResult::NoMatch && self.steps >= self.search_limit {
            return VmResult::Interrupted;
        }
        result
    }

    #[inline(always)]
    fn step(&mut self) -> Option<VmResult> {
        self.steps += 1;
        if self.steps >= self.next_checkpoint {
            return self.reach_checkpoint();
        }
        None
    }

    /// The VM loop. With `FAST`, it is specialized for non-Unicode, forward-only patterns, without surrogate pair
    /// checks or backward mode branches.
    fn run_loop<const FAST: bool>(&mut self) -> VmResult {
        let program = self.program;
        let instructions = &program.instructions;
        let unicode = !FAST && program.unicode;
        let unicode_sets = unicode && program.unicode_sets;
        loop {
            if let Some(result) = self.step() {
                return result;
            }

            let Some(instruction) = instructions.get(self.pc as usize) else {
                // Past the last instruction, this path does not match.
                if !self.backtrack() {
                    return VmResult::NoMatch;
                }
                continue;
            };

            let matched = match instruction {
                Instruction::Char(c) => self.consume_char_if::<FAST>(|vm, cp| {
                    if vm.modifiers.ignore_case {
                        case_fold_eq(cp, *c, unicode)
                    } else {
                        cp == *c
                    }
                }),

                Instruction::Literal {
                    first,
                    ignore_case,
                    rest_start,
                    rest_len,
                } => {
                    // NB: The compiler emits literals only for forward matching, of code units that are characters of
                    //     their own in Unicode mode too.
                    debug_assert!(!self.backward);
                    // NB: Each code unit after the first that is compared costs a step, as the Char instructions of
                    //     the literal did. A match needs no checkpoint here, as the next instruction looks first.
                    match literal_matches_at(self.input, self.pos, *first, *ignore_case, unicode, || {
                        program.literal_rest(*rest_start, *rest_len)
                    }) {
                        Ok(()) => {
                            self.steps += u64::from(*rest_len);
                            self.pos += 1 + *rest_len as usize;
                            self.pc += 1;
                            true
                        }
                        Err(rest_compared) => {
                            if rest_compared != 0 {
                                self.steps += rest_compared as u64;
                                if self.steps >= self.next_checkpoint
                                    && let Some(result) = self.reach_checkpoint()
                                {
                                    return result;
                                }
                            }
                            false
                        }
                    }
                }

                Instruction::CharNoCase(lo, _hi) => {
                    self.consume_char_if::<FAST>(|_, cp| case_fold_eq(cp, *lo, unicode))
                }

                Instruction::AnyChar { dot_all } => {
                    self.consume_char_if::<FAST>(|vm, cp| *dot_all || vm.modifiers.dot_all || !is_line_terminator(cp))
                }

                Instruction::CharClass { class, negated } => {
                    let ranges = program.class(*class);
                    self.consume_char_if::<FAST>(|vm, cp| {
                        match_char_class(cp, ranges, vm.modifiers.ignore_case, unicode, unicode_sets) != *negated
                    })
                }

                Instruction::BuiltinClass(class) => self.consume_char_if::<FAST>(|vm, cp| {
                    match_builtin_class(cp, *class, vm.modifiers.ignore_case && unicode)
                }),

                Instruction::UnicodeProperty(index) => {
                    let data = program.unicode_property(*index);
                    self.consume_char_if::<FAST>(|vm, cp| data.matches(cp, vm.modifiers.ignore_case && unicode))
                }

                Instruction::SimpleMatch(index) => {
                    let matcher = program.matcher(*index);
                    self.consume_char_if::<FAST>(|vm, cp| vm.match_simple(cp, matcher))
                }

                Instruction::Jump(target) => {
                    self.pc = *target;
                    true
                }

                Instruction::Split { prefer, other } => {
                    // OPTIMIZATION: A preferred path that starts by matching a character the input does not have here
                    //               fails right away, which would backtrack to the other path with nothing changed. So
                    //               take the other path without saving a backtrack state.
                    if FAST
                        && !self.modifiers.ignore_case
                        && Self::fails_at_first_code_unit(program, &self.modifiers, *prefer, self.input, self.pos)
                    {
                        self.pc = *other;
                    } else {
                        self.push_backtrack(*other, self.pos);
                        self.pc = *prefer;
                    }
                    true
                }

                Instruction::LiteralAlternatives(index) => {
                    let alternatives = &program.literal_alternatives[*index as usize];
                    match self.code_point_in::<FAST>() {
                        Some(cp) if cp < 0x80 => self.pc = alternatives.starts_by_ascii_character[cp as usize],
                        _ => {
                            self.push_backtrack(alternatives.other, self.pos);
                            self.pc = alternatives.prefer;
                        }
                    }
                    true
                }

                Instruction::Save(_) | Instruction::ClearRegisters { .. } => {
                    // With `FAST`, consecutive Save/ClearRegisters instructions take one step.
                    // NB: Writing many registers costs more steps, so that the limit and the interrupt flag still bound
                    //     the time that a match takes.
                    let mut written = 0;
                    loop {
                        match instructions.get(self.pc as usize) {
                            Some(Instruction::Save(register)) => {
                                let mut register = *register as usize;
                                // Backward matching swaps the start and end of each capture.
                                if !FAST && self.backward && register < (program.capture_count as usize + 1) * 2 {
                                    register ^= 1;
                                }
                                if register < self.registers.len() {
                                    self.set_register(register, self.pos as i32);
                                }
                                written += 1;
                            }
                            Some(Instruction::ClearRegisters { first, count }) => {
                                let first = *first as usize;
                                for register in first..(first + *count as usize).min(self.registers.len()) {
                                    self.set_register(register, -1);
                                }
                                written += u64::from(*count);
                            }
                            _ => break,
                        }
                        self.pc += 1;
                        if !FAST {
                            break;
                        }
                    }
                    self.steps += written / REGISTER_WRITES_PER_STEP;
                    true
                }

                Instruction::AssertStart { multiline } => self.handle_assert_start(*multiline),

                Instruction::AssertEnd { multiline } => self.handle_assert_end(*multiline),

                Instruction::AssertWordBoundary => self.handle_word_boundary_assert(true),

                Instruction::AssertNonWordBoundary => self.handle_word_boundary_assert(false),

                Instruction::Match => {
                    return VmResult::Match;
                }

                Instruction::Fail => false,

                Instruction::Backref(index) => self.handle_backref(*index),

                Instruction::BackrefNamed(index) => self.handle_backref_named(program.backref_name(*index)),

                Instruction::RepeatStart { counter_reg } => {
                    self.handle_repeat_start(*counter_reg);
                    true
                }

                Instruction::RepeatCheck { check, body } => {
                    self.handle_repeat_check(program.repeat_check(*check), *body)
                }

                Instruction::LookStart { positive, forward, end } => {
                    match self.handle_look_start(*positive, *forward, *end) {
                        Ok(matched) => matched,
                        Err(result) => return result,
                    }
                }

                Instruction::LookEnd => {
                    return VmResult::Match;
                }

                Instruction::PushModifiers {
                    ignore_case,
                    multiline,
                    dot_all,
                } => {
                    self.handle_push_modifiers(*ignore_case, *multiline, *dot_all);
                    true
                }

                Instruction::PopModifiers => {
                    self.handle_pop_modifiers();
                    true
                }

                Instruction::Nop => {
                    self.pc += 1;
                    true
                }

                Instruction::StringPropertyMatch(index) => {
                    let string_property = program.string_property(*index);
                    self.handle_string_property_match(&string_property.strings, &string_property.property)
                }

                Instruction::ProgressCheck(reg) => {
                    let reg = *reg as usize;
                    let last_pos = self.registers[reg];
                    if last_pos == self.pos as i32 {
                        false
                    } else {
                        self.set_register(reg, self.pos as i32);
                        self.pc += 1;
                        true
                    }
                }

                Instruction::GreedyLoop { index, .. } => {
                    let SimpleLoop { matcher, min, max, .. } = program.simple_loop(*index);
                    let start_pos = self.pos;

                    let mut minimum_pos = start_pos;
                    let count = if FAST && !BUDGETED {
                        Self::greedy_consume_fast(self.input, &mut self.pos, matcher, &self.modifiers, *max)
                    } else {
                        let mut count: u32 = 0;
                        while max.is_none_or(|max| count < max)
                            && let Some(cp) = self.current_code_point()
                            && self.match_simple(cp, matcher)
                        {
                            self.advance_char();
                            count += 1;
                            if BUDGETED {
                                if count == *min {
                                    minimum_pos = self.pos;
                                }
                                if let Some(result) = self.step() {
                                    return result;
                                }
                            }
                        }
                        count
                    };

                    if count < *min {
                        self.pos = start_pos;
                        false
                    } else {
                        if count > *min {
                            if BUDGETED {
                                self.push_greedy_backtrack(self.pc, minimum_pos, self.pos, 0);
                            } else {
                                self.push_greedy_backtrack(self.pc, start_pos, self.pos, *min);
                            }
                        }
                        self.pc += 1;
                        true
                    }
                }

                Instruction::LazyLoop(index) => {
                    let SimpleLoop { matcher, min, max, .. } = program.simple_loop(*index);
                    let start_pos = self.pos;

                    let mut count: u32 = 0;
                    while count < *min
                        && let Some(cp) = self.code_point_in::<FAST>()
                        && self.match_simple(cp, matcher)
                    {
                        self.advance_char_in::<FAST>();
                        count += 1;
                        if BUDGETED && let Some(result) = self.step() {
                            return result;
                        }
                    }

                    if count < *min {
                        self.pos = start_pos;
                        false
                    } else {
                        self.push_lazy_backtrack(self.pc, self.pos, *max, *min);
                        self.pc += 1;
                        true
                    }
                }
            };

            if !matched && !self.backtrack() {
                return VmResult::NoMatch;
            }
        }
    }

    /// Like `current_code_point()`, in the VM loop that `FAST` specializes.
    #[inline(always)]
    fn code_point_in<const FAST: bool>(&self) -> Option<u32> {
        if FAST {
            (self.pos < self.input_len()).then(|| u32::from(self.input_code_unit(self.pos)))
        } else {
            self.current_code_point()
        }
    }

    /// Like `advance_char()`, in the VM loop that `FAST` specializes.
    #[inline(always)]
    fn advance_char_in<const FAST: bool>(&mut self) {
        if FAST {
            self.pos += 1;
        } else {
            self.advance_char();
        }
    }

    /// Consumes the current character and moves to the next instruction if there is a character that `matches`.
    #[inline(always)]
    fn consume_char_if<const FAST: bool>(&mut self, matches: impl FnOnce(&Self, u32) -> bool) -> bool {
        let Some(cp) = self.code_point_in::<FAST>() else {
            return false;
        };
        if !matches(self, cp) {
            return false;
        }
        self.advance_char_in::<FAST>();
        self.pc += 1;
        true
    }

    // Opcode handlers of the VM loop. Those that can fail return whether the current path still matches.
    #[inline(always)]
    fn handle_assert_start(&mut self, multiline: bool) -> bool {
        let multiline = multiline || self.modifiers.multiline;
        let at_start = self.pos == 0 || (multiline && is_line_terminator(self.input_code_unit(self.pos - 1) as u32));
        if at_start {
            self.pc += 1;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn handle_assert_end(&mut self, multiline: bool) -> bool {
        let multiline = multiline || self.modifiers.multiline;
        let at_end =
            self.pos >= self.input_len() || (multiline && is_line_terminator(self.input_code_unit(self.pos) as u32));
        if at_end {
            self.pc += 1;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn handle_word_boundary_assert(&mut self, should_match_boundary: bool) -> bool {
        if self.at_word_boundary() == should_match_boundary {
            self.pc += 1;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn handle_backref(&mut self, index: u32) -> bool {
        if self.match_backref(index) {
            self.pc += 1;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn handle_backref_named(&mut self, name: &str) -> bool {
        if self.match_backref_named(name) {
            self.pc += 1;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn handle_repeat_start(&mut self, counter_reg: u32) {
        let reg = counter_reg as usize;
        if reg < self.registers.len() {
            self.set_register(reg, 0);
        }
        self.pc += 1;
    }

    #[inline(always)]
    fn handle_repeat_check(&mut self, check: &RepeatCheck, body: u32) -> bool {
        let RepeatCheck {
            counter_reg,
            progress_reg,
            min,
            max,
            greedy,
        } = *check;
        let count = self.registers[counter_reg as usize] as u32 + 1;

        if let Some(progress_reg) = progress_reg {
            // Per ECMA-262 RepeatMatcher step 2.b, only a repetition that is not required has to match something.
            if count > min && self.registers[progress_reg as usize] == self.pos as i32 {
                return false;
            }
            self.set_register(progress_reg as usize, self.pos as i32);
        }
        self.set_register(counter_reg as usize, count as i32);

        let after = self.pc + 1;
        if count < min {
            self.pc = body;
        } else if max.is_some_and(|max| count >= max) {
            self.pc = after;
        } else {
            let (prefer, other) = if greedy { (body, after) } else { (after, body) };
            self.push_backtrack(other, self.pos);
            self.pc = prefer;
        }
        true
    }

    fn handle_look_start(&mut self, positive: bool, forward: bool, end: u32) -> Result<bool, VmResult> {
        let saved_pos = self.pos;
        let saved_bt_len = self.backtrack_stack.len();
        let saved_trail_len = self.register_trail.len();
        let saved_modifier_trail_len = self.modifier_trail.len();
        let saved_modifiers = self.modifiers;
        let saved_bt_floor = self.bt_floor;
        let saved_backward = self.backward;

        self.bt_floor = saved_bt_len;
        self.pc += 1; // Skip to body start.
        self.backward = !forward;

        self.lookaround_depth += 1;
        let body_result = self.run();
        self.lookaround_depth -= 1;

        self.bt_floor = saved_bt_floor;
        self.backward = saved_backward;
        self.pos = saved_pos;
        self.backtrack_stack.truncate(saved_bt_len);

        if matches!(body_result, VmResult::LimitExceeded | VmResult::Interrupted) {
            return Err(body_result);
        }
        let body_matched = body_result == VmResult::Match;

        // NB: A body that matched keeps its register writes on the trail, so that backtracking past this assertion
        //     undoes them too.
        if positive {
            if body_matched {
                self.pc = end;
            } else {
                self.undo_register_writes(saved_trail_len);
                self.undo_modifier_changes(saved_modifier_trail_len);
                self.modifiers = saved_modifiers;
                return Ok(false);
            }
        } else {
            self.undo_register_writes(saved_trail_len);
            self.undo_modifier_changes(saved_modifier_trail_len);
            self.modifiers = saved_modifiers;
            if body_matched {
                return Ok(false);
            }
            self.pc = end;
        }

        Ok(true)
    }

    #[inline(always)]
    fn handle_push_modifiers(&mut self, ignore_case: Option<bool>, multiline: Option<bool>, dot_all: Option<bool>) {
        self.modifier_stack.push(self.modifiers);
        if self.needs_undo_entries() {
            self.modifier_trail.push(ModifierUndo::Pushed);
        } else {
            self.modifier_trail.clear();
        }
        if let Some(v) = ignore_case {
            self.modifiers.ignore_case = v;
        }
        if let Some(v) = multiline {
            self.modifiers.multiline = v;
        }
        if let Some(v) = dot_all {
            self.modifiers.dot_all = v;
        }
        self.pc += 1;
    }

    #[inline(always)]
    fn handle_pop_modifiers(&mut self) {
        if let Some(prev) = self.modifier_stack.pop() {
            if self.needs_undo_entries() {
                self.modifier_trail.push(ModifierUndo::Popped(prev));
            } else {
                self.modifier_trail.clear();
            }
            self.modifiers = prev;
        }
        self.pc += 1;
    }

    fn handle_string_property_match(&mut self, strings: &[u32], property: &UnicodePropertyData) -> bool {
        // Try multi-codepoint strings first (longest match, atomic).
        let mut matched_len = 0usize;
        let mut offset = 0usize;
        while offset < strings.len() {
            let slen = strings[offset] as usize;
            offset += 1;
            if offset + slen > strings.len() {
                break;
            }
            // Try to match this string at current position.
            let mut ok = true;
            let mut try_pos = self.pos;
            for i in 0..slen {
                let expected = strings[offset + i];
                if self.backward {
                    if try_pos == 0 {
                        ok = false;
                        break;
                    }
                    try_pos -= 1;
                    let cu = self.input_code_unit(try_pos);
                    if self.program.unicode
                        && is_utf16_low_surrogate(cu)
                        && try_pos > 0
                        && is_utf16_high_surrogate(self.input_code_unit(try_pos - 1))
                    {
                        try_pos -= 1;
                        let cp = decode_utf16_surrogate_pair(self.input_code_unit(try_pos), cu);
                        if cp != expected {
                            ok = false;
                            break;
                        }
                    } else if u32::from(cu) != expected {
                        ok = false;
                        break;
                    }
                } else {
                    if try_pos >= self.input_len() {
                        ok = false;
                        break;
                    }
                    let cu = self.input_code_unit(try_pos);
                    if self.program.unicode
                        && is_utf16_high_surrogate(cu)
                        && try_pos + 1 < self.input_len()
                        && is_utf16_low_surrogate(self.input_code_unit(try_pos + 1))
                    {
                        let cp = decode_utf16_surrogate_pair(cu, self.input_code_unit(try_pos + 1));
                        if cp != expected {
                            ok = false;
                            break;
                        }
                        try_pos += 2;
                    } else {
                        if u32::from(cu) != expected {
                            ok = false;
                            break;
                        }
                        try_pos += 1;
                    }
                }
            }
            if ok && slen > 0 {
                // Use this match (longest first, atomic).
                matched_len = try_pos.abs_diff(self.pos);
                break;
            }
            offset += slen;
        }

        if matched_len > 0 {
            if self.backward {
                self.pos -= matched_len;
            } else {
                self.pos += matched_len;
            }
            self.pc += 1;
            return true;
        }

        // Fall back to single-codepoint property match.
        self.consume_char_if::<false>(|_, cp| property.matches(cp, false))
    }

    /// Get the current code point.
    /// In Unicode mode, decodes surrogate pairs into a single code point.
    /// In non-Unicode mode, returns individual code units.
    #[inline(always)]
    fn current_code_point(&self) -> Option<u32> {
        if self.backward {
            // Backward mode: read character to the LEFT of current position.
            if self.pos == 0 {
                return None;
            }
            // NB: A lookbehind that starts between surrogate halves has no
            // complete Unicode code point immediately to its left.
            if self.program.unicode
                && self.pos < self.input_len()
                && is_utf16_low_surrogate(self.input_code_unit(self.pos))
                && is_utf16_high_surrogate(self.input_code_unit(self.pos - 1))
            {
                return None;
            }
            let cu = self.input_code_unit(self.pos - 1);
            // In Unicode mode, check for surrogate pair (low surrogate preceded by high).
            if self.program.unicode
                && is_utf16_low_surrogate(cu)
                && self.pos >= 2
                && is_utf16_high_surrogate(self.input_code_unit(self.pos - 2))
            {
                Some(decode_utf16_surrogate_pair(self.input_code_unit(self.pos - 2), cu))
            } else {
                Some(u32::from(cu))
            }
        } else {
            if self.pos >= self.input_len() {
                return None;
            }
            let cu = self.input_code_unit(self.pos);
            // Only decode surrogate pairs in Unicode mode.
            if self.program.unicode
                && is_utf16_high_surrogate(cu)
                && self.pos + 1 < self.input_len()
                && is_utf16_low_surrogate(self.input_code_unit(self.pos + 1))
            {
                Some(decode_utf16_surrogate_pair(cu, self.input_code_unit(self.pos + 1)))
            } else if self.program.unicode
                && is_utf16_low_surrogate(cu)
                && self.pos > 0
                && is_utf16_high_surrogate(self.input_code_unit(self.pos - 1))
            {
                None
            } else {
                Some(u32::from(cu))
            }
        }
    }

    /// Advance past the current character.
    /// In Unicode mode, advances past surrogate pairs (2 code units).
    /// In non-Unicode mode, advances by 1 code unit.
    #[inline(always)]
    fn advance_char(&mut self) {
        if self.backward {
            // Backward mode: move position LEFT.
            if self.pos > 0 {
                self.pos -= 1;
                if self.program.unicode
                    && self.pos > 0
                    && is_utf16_low_surrogate(self.input_code_unit(self.pos))
                    && is_utf16_high_surrogate(self.input_code_unit(self.pos - 1))
                {
                    self.pos -= 1;
                }
            }
        } else if self.pos < self.input_len() {
            let cu = self.input_code_unit(self.pos);
            self.pos += 1;
            if self.program.unicode
                && is_utf16_high_surrogate(cu)
                && self.pos < self.input_len()
                && is_utf16_low_surrogate(self.input_code_unit(self.pos))
            {
                self.pos += 1;
            }
        }
    }

    /// Whether the path at `pc` starts with matches of single code units, outside of ignore-case and Unicode mode, one
    /// of which fails on the input from `pos` on, or with an assertion of the start of the input that fails. Saves and
    /// clears of registers in between change nothing a failure would not undo.
    #[inline(always)]
    fn fails_at_first_code_unit(
        program: &Program,
        modifiers: &ActiveModifiers,
        mut pc: u32,
        input: I,
        mut pos: usize,
    ) -> bool {
        const MAX_CODE_UNITS_CHECKED: usize = 4;
        let mut checked = 0;
        while checked < MAX_CODE_UNITS_CHECKED {
            let code_unit = (pos < input.len()).then(|| u32::from(input.code_unit(pos)));
            let matches = match program.instructions.get(pc as usize) {
                Some(Instruction::Char(character)) => code_unit == Some(*character),
                Some(Instruction::Literal {
                    first,
                    rest_start,
                    rest_len,
                    ignore_case: false,
                }) => {
                    if code_unit != Some(u32::from(*first)) {
                        return true;
                    }
                    let rest = program.literal_rest(*rest_start, *rest_len);
                    let budget = MAX_CODE_UNITS_CHECKED - checked - 1;
                    for (offset, &expected) in rest.iter().take(budget).enumerate() {
                        let position = pos + 1 + offset;
                        if position >= input.len() || input.code_unit(position) != expected {
                            return true;
                        }
                    }
                    if rest.len() >= budget {
                        return false;
                    }
                    pc += 1;
                    pos += 1 + rest.len();
                    checked += 1 + rest.len();
                    continue;
                }
                Some(Instruction::CharClass { class, negated }) => {
                    let ranges = program.class(*class);
                    code_unit.is_some_and(|code_unit| ranges.contains(code_unit) != *negated)
                }
                Some(Instruction::GreedyLoop { index, .. } | Instruction::LazyLoop(index)) => {
                    let simple_loop = program.simple_loop(*index);
                    return simple_loop.min != 0
                        && !code_unit.is_some_and(|code_unit| {
                            match_simple_in_program(program, modifiers, code_unit, &simple_loop.matcher)
                        });
                }
                Some(Instruction::AssertStart { multiline }) if !(*multiline || modifiers.multiline) => {
                    if pos != 0 {
                        return true;
                    }
                    pc += 1;
                    continue;
                }
                Some(Instruction::Save(_) | Instruction::ClearRegisters { .. }) => {
                    pc += 1;
                    continue;
                }
                _ => return false,
            };
            if !matches {
                return true;
            }
            pc += 1;
            pos += 1;
            checked += 1;
        }
        false
    }

    /// Push a backtrack state that restores the current registers.
    #[inline(always)]
    fn push_backtrack(&mut self, pc: u32, pos: usize) {
        self.backtrack_stack.push(SavedState::Normal {
            pc,
            pos,
            trail_len: self.register_trail.len(),
            modifiers: self.modifiers,
            modifier_trail_len: self.modifier_trail.len(),
        });
    }

    /// Push a greedy loop backtrack state.
    #[inline(always)]
    fn push_greedy_backtrack(&mut self, pc: u32, start_pos: usize, current_pos: usize, min: u32) {
        self.backtrack_stack.push(SavedState::Greedy {
            pc,
            start_pos,
            current_pos,
            trail_len: self.register_trail.len(),
            min,
            backward: self.backward,
            modifiers: self.modifiers,
            modifier_trail_len: self.modifier_trail.len(),
        });
    }

    /// Push a lazy loop backtrack state.
    #[inline(always)]
    fn push_lazy_backtrack(&mut self, pc: u32, pos: usize, max: Option<u32>, consumed: u32) {
        self.backtrack_stack.push(SavedState::Lazy {
            pc,
            pos,
            trail_len: self.register_trail.len(),
            max,
            consumed,
            modifiers: self.modifiers,
            modifier_trail_len: self.modifier_trail.len(),
        });
    }

    /// Undo the changes to the modifier stack recorded after the trail had `trail_len` entries, most recent first.
    fn undo_modifier_changes(&mut self, trail_len: usize) {
        while self.modifier_trail.len() > trail_len {
            match self.modifier_trail.pop() {
                Some(ModifierUndo::Pushed) => {
                    self.modifier_stack.pop();
                }
                Some(ModifierUndo::Popped(modifiers)) => self.modifier_stack.push(modifiers),
                None => break,
            }
        }
    }

    #[inline(always)]
    fn needs_undo_entries(&self) -> bool {
        !self.backtrack_stack.is_empty() || self.lookaround_depth != 0
    }

    /// Write a register, recording its old value when a saved state may need it.
    #[inline(always)]
    fn set_register(&mut self, register: usize, value: i32) {
        let old_value = self.registers[register];
        if old_value == value {
            return;
        }
        if self.needs_undo_entries() {
            self.register_trail.push(RegisterUndo {
                register: register as u32,
                value: old_value,
            });
        } else {
            self.register_trail.clear();
        }
        self.registers[register] = value;
    }

    /// Undo the register writes recorded after the trail had `trail_len` entries, most recent first.
    #[inline(always)]
    fn undo_register_writes(&mut self, trail_len: usize) {
        for undo in self.register_trail.drain(trail_len..).rev() {
            self.registers[undo.register as usize] = undo.value;
        }
    }

    fn count_available_same_matcher_chars(
        &self,
        mut pos: usize,
        matcher: &SimpleMatch,
        max: u32,
        backward: bool,
    ) -> u32 {
        let mut count = 0;

        while count < max {
            let cp = if backward {
                let next_pos = self.retreat_one_char(pos);
                if next_pos == pos {
                    break;
                }
                pos = next_pos;
                decode_code_point(self.program.unicode, self.input, pos)
            } else {
                if pos >= self.input_len() {
                    break;
                }
                let cp = decode_code_point(self.program.unicode, self.input, pos);
                pos = self.advance_one_char(pos);
                cp
            };

            if !self.match_simple(cp, matcher) {
                break;
            }

            count += 1;
        }

        count
    }

    fn same_matcher_loop_suffix_deficit(&self, pc: usize, current_pos: usize, backward: bool) -> Option<u32> {
        let SimpleLoop {
            matcher,
            same_matcher_suffix_min,
            ..
        } = match self.program.instructions.get(pc) {
            Some(Instruction::GreedyLoop {
                index,
                same_matcher_suffix: true,
            }) => self.program.simple_loop(*index),
            _ => return None,
        };

        let suffix_min = (*same_matcher_suffix_min)?;
        let available = self.count_available_same_matcher_chars(current_pos, matcher, suffix_min, backward);
        let deficit = suffix_min.saturating_sub(available);
        (deficit > 0).then_some(deficit)
    }

    fn retreat_n_chars(&self, mut pos: usize, count: u32) -> Option<usize> {
        if !self.program.unicode {
            return pos.checked_sub(count as usize);
        }
        for _ in 0..count {
            let next = self.retreat_one_char(pos);
            if next == pos {
                return None;
            }
            pos = next;
        }
        Some(pos)
    }

    fn advance_n_chars(&self, mut pos: usize, count: u32) -> Option<usize> {
        if !self.program.unicode {
            return pos.checked_add(count as usize);
        }
        for _ in 0..count {
            let next = self.advance_one_char(pos);
            if next == pos {
                return None;
            }
            pos = next;
        }
        Some(pos)
    }

    fn backtrack(&mut self) -> bool {
        if self.backtrack_stack.len() <= self.bt_floor {
            return false;
        }
        if let Some(state) = self.backtrack_stack.pop() {
            match state {
                SavedState::Normal {
                    pc,
                    pos,
                    trail_len,
                    modifiers,
                    modifier_trail_len,
                } => {
                    self.pc = pc;
                    self.pos = pos;
                    self.undo_register_writes(trail_len);
                    self.modifiers = modifiers;
                    self.undo_modifier_changes(modifier_trail_len);
                }
                SavedState::Greedy {
                    pc,
                    start_pos,
                    current_pos,
                    trail_len,
                    min,
                    backward,
                    modifiers,
                    modifier_trail_len,
                } => {
                    self.undo_register_writes(trail_len);
                    self.modifiers = modifiers;
                    self.undo_modifier_changes(modifier_trail_len);

                    // Give back one character per VM step. A scan for the next literal could skip the budget check.
                    if BUDGETED {
                        self.pos = if backward {
                            self.advance_one_char(current_pos)
                        } else {
                            self.retreat_one_char(current_pos)
                        };
                        if self.pos != start_pos {
                            self.push_greedy_backtrack(pc, start_pos, self.pos, 0);
                        }
                        self.pc = pc + 1;
                        return true;
                    }

                    let same_matcher_loop_suffix_deficit =
                        self.same_matcher_loop_suffix_deficit(pc as usize, current_pos, backward);

                    if backward {
                        // Backward mode (lookbehind): the greedy loop consumed
                        // leftward from start_pos to current_pos.
                        // start_pos >= current_pos. Backtracking means giving
                        // back characters by moving current_pos to the RIGHT
                        // (toward start_pos). The limit is that we must keep
                        // at least `min` characters consumed, so max_pos is
                        // start_pos retreated left by `min` characters.
                        let max_pos = if self.program.unicode {
                            let mut p = start_pos;
                            for _ in 0..min {
                                p = self.retreat_one_char(p);
                            }
                            p
                        } else {
                            start_pos - min as usize
                        };

                        let next_inst = self.program.instructions.get(pc as usize + 1);
                        let new_pos = if let Some(suffix_deficit) = same_matcher_loop_suffix_deficit {
                            let Some(pos) = self.advance_n_chars(current_pos, suffix_deficit) else {
                                return self.backtrack();
                            };
                            if pos > max_pos {
                                return self.backtrack();
                            }
                            pos
                        } else {
                            match next_inst {
                                Some(Instruction::Char(target)) if !self.modifiers.ignore_case && *target <= 0xFFFF => {
                                    let target = *target as u16;
                                    // In backward mode the next Char reads the code
                                    // point immediately to the left of the current
                                    // position, so scan candidate boundaries and
                                    // check the code unit before each boundary.
                                    let mut scan_pos = self.advance_one_char(current_pos);
                                    loop {
                                        if scan_pos > max_pos {
                                            return self.backtrack();
                                        }
                                        if scan_pos > 0 && self.input_code_unit(scan_pos - 1) == target {
                                            break scan_pos;
                                        }
                                        let next_scan_pos = self.advance_one_char(scan_pos);
                                        if next_scan_pos == scan_pos {
                                            return self.backtrack();
                                        }
                                        scan_pos = next_scan_pos;
                                    }
                                }
                                Some(Instruction::Char(target)) if !self.modifiers.ignore_case && *target > 0xFFFF => {
                                    let (hi, lo) = encode_utf16_surrogate_pair(*target);
                                    let mut scan_pos = self.advance_one_char(current_pos);
                                    loop {
                                        if scan_pos > max_pos {
                                            return self.backtrack();
                                        }
                                        if scan_pos >= 2
                                            && self.input_code_unit(scan_pos - 2) == hi
                                            && self.input_code_unit(scan_pos - 1) == lo
                                        {
                                            break scan_pos;
                                        }
                                        let next_scan_pos = self.advance_one_char(scan_pos);
                                        if next_scan_pos == scan_pos {
                                            return self.backtrack();
                                        }
                                        scan_pos = next_scan_pos;
                                    }
                                }
                                _ => {
                                    // Give back one character: advance rightward.
                                    let advanced = self.advance_one_char(current_pos);
                                    if advanced > max_pos {
                                        return self.backtrack();
                                    }
                                    advanced
                                }
                            }
                        };

                        // Push updated state if we can still give back more.
                        if new_pos < max_pos {
                            let trail_len = self.register_trail.len();
                            self.backtrack_stack.push(SavedState::Greedy {
                                pc,
                                start_pos,
                                current_pos: new_pos,
                                trail_len,
                                min,
                                backward,
                                modifiers,
                                modifier_trail_len,
                            });
                        }

                        self.pos = new_pos;
                        self.pc = pc + 1;
                    } else {
                        // Forward mode: the greedy loop consumed rightward from
                        // start_pos to current_pos. Backtracking means giving
                        // back characters by moving current_pos LEFT.

                        // Compute minimum position by advancing `min` characters
                        // from start_pos. In Unicode mode supplementary characters
                        // occupy 2 code units, so we cannot simply add `min`.
                        let min_pos = if self.program.unicode {
                            let mut p = start_pos;
                            for _ in 0..min {
                                p = self.advance_one_char(p);
                            }
                            p
                        } else {
                            start_pos + min as usize
                        };

                        // Optimization: peek at the next instruction. If it's a
                        // Char, scan backward for that char to skip positions
                        // that can't match.
                        let next_inst = self.program.instructions.get(pc as usize + 1);
                        let new_pos = if let Some(suffix_deficit) = same_matcher_loop_suffix_deficit {
                            let Some(pos) = self.retreat_n_chars(current_pos, suffix_deficit) else {
                                return self.backtrack();
                            };
                            if pos < min_pos {
                                return self.backtrack();
                            }
                            pos
                        } else {
                            match (next_inst, self.program.leading_code_unit(next_inst)) {
                                // Every position the loop could give back is before the end of the input.
                                (Some(Instruction::AssertEnd { multiline: false }), _) if !self.modifiers.multiline => {
                                    return self.backtrack();
                                }
                                (_, Some(target)) if !self.modifiers.ignore_case => {
                                    // BMP char: scan code units directly.
                                    let mut scan_pos = if current_pos > 0 { current_pos - 1 } else { 0 };
                                    loop {
                                        if scan_pos < min_pos {
                                            return self.backtrack();
                                        }
                                        if self.input_code_unit(scan_pos) == target {
                                            break scan_pos;
                                        }
                                        if scan_pos == 0 {
                                            return self.backtrack();
                                        }
                                        scan_pos -= 1;
                                    }
                                }
                                (Some(Instruction::Char(target)), _)
                                    if !self.modifiers.ignore_case && *target > 0xFFFF =>
                                {
                                    // Supplementary char: scan for the surrogate pair.
                                    let (hi, lo) = encode_utf16_surrogate_pair(*target);
                                    let mut scan_pos = if current_pos > 1 { current_pos - 2 } else { 0 };
                                    loop {
                                        if scan_pos < min_pos {
                                            return self.backtrack();
                                        }
                                        if scan_pos + 1 < self.input_len()
                                            && self.input_code_unit(scan_pos) == hi
                                            && self.input_code_unit(scan_pos + 1) == lo
                                        {
                                            break scan_pos;
                                        }
                                        if scan_pos == 0 {
                                            return self.backtrack();
                                        }
                                        scan_pos -= 1;
                                    }
                                }
                                _ => {
                                    // Default: retreat one character.
                                    let retreated = self.retreat_one_char(current_pos);
                                    if retreated < min_pos {
                                        return self.backtrack();
                                    }
                                    retreated
                                }
                            }
                        };

                        // Push updated greedy state for further backtracking.
                        if new_pos > min_pos {
                            let trail_len = self.register_trail.len();
                            self.backtrack_stack.push(SavedState::Greedy {
                                pc,
                                start_pos,
                                current_pos: new_pos,
                                trail_len,
                                min,
                                backward,
                                modifiers,
                                modifier_trail_len,
                            });
                        }

                        self.pos = new_pos;
                        self.pc = pc + 1;
                    }
                }
                SavedState::Lazy {
                    pc,
                    pos,
                    trail_len,
                    max,
                    consumed,
                    modifiers,
                    modifier_trail_len,
                } => {
                    self.undo_register_writes(trail_len);
                    self.modifiers = modifiers;
                    self.undo_modifier_changes(modifier_trail_len);

                    // Check if we can consume one more.
                    if max.is_some_and(|m| consumed >= m) {
                        // At max — can't consume more.
                        return self.backtrack();
                    }

                    // Try to consume one more character.
                    self.pos = pos;
                    if let Some(cp) = self.current_code_point() {
                        let program = self.program;
                        let matcher = match &program.instructions[pc as usize] {
                            Instruction::LazyLoop(index) => &program.simple_loop(*index).matcher,
                            _ => unreachable!(),
                        };
                        if self.match_simple(cp, matcher) {
                            self.advance_char();
                            let new_pos = self.pos;

                            // Push another lazy state for further backtracking.
                            self.push_lazy_backtrack(pc, new_pos, max, consumed + 1);

                            self.pc = pc + 1; // Continue to instruction after the loop.
                        } else {
                            // Can't match — continue backtracking.
                            return self.backtrack();
                        }
                    } else {
                        return self.backtrack();
                    }
                }
            }
            true
        } else {
            false
        }
    }

    /// Check if a code point matches a SimpleMatch.
    #[inline(always)]
    fn match_simple(&self, cp: u32, matcher: &SimpleMatch) -> bool {
        match_simple_in_program(self.program, &self.modifiers, cp, matcher)
    }

    /// Move position back by one character (handling surrogate pairs in unicode mode).
    #[inline(always)]
    fn retreat_one_char(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        if self.program.unicode
            && pos >= 2
            && is_utf16_low_surrogate(self.input_code_unit(pos - 1))
            && is_utf16_high_surrogate(self.input_code_unit(pos - 2))
        {
            pos - 2
        } else {
            pos - 1
        }
    }

    /// Move position forward by one character (handling surrogate pairs in unicode mode).
    #[inline(always)]
    fn advance_one_char(&self, pos: usize) -> usize {
        if pos >= self.input_len() {
            return pos;
        }
        let mut p = pos + 1;
        if self.program.unicode
            && p < self.input_len()
            && is_utf16_low_surrogate(self.input_code_unit(p))
            && p >= 1
            && is_utf16_high_surrogate(self.input_code_unit(p - 1))
        {
            p += 1;
        }
        p
    }

    /// Fast greedy consume loop for non-unicode, non-backward mode.
    /// Returns the number of characters consumed.
    #[inline(always)]
    fn greedy_consume_fast(
        input: I,
        pos: &mut usize,
        matcher: &SimpleMatch,
        modifiers: &ActiveModifiers,
        max: Option<u32>,
    ) -> u32 {
        let mut count: u32 = 0;
        let len = input.len();
        let limit = max.unwrap_or(u32::MAX);

        match matcher {
            SimpleMatch::AnyChar { dot_all } => {
                let dot_all = *dot_all || modifiers.dot_all;
                if dot_all {
                    // Match everything: just advance to end (or limit).
                    let advance = std::cmp::min(len - *pos, limit as usize);
                    *pos += advance;
                    count = advance as u32;
                } else {
                    // Match everything except line terminators.
                    while *pos < len && count < limit {
                        if is_line_terminator(input.code_unit(*pos) as u32) {
                            break;
                        }
                        *pos += 1;
                        count += 1;
                    }
                }
            }
            SimpleMatch::Char(c) => {
                let c = *c as u16;
                if modifiers.ignore_case {
                    while *pos < len && count < limit {
                        if !case_fold_eq(input.code_unit(*pos) as u32, c as u32, false) {
                            break;
                        }
                        *pos += 1;
                        count += 1;
                    }
                } else {
                    while *pos < len && count < limit {
                        if input.code_unit(*pos) != c {
                            break;
                        }
                        *pos += 1;
                        count += 1;
                    }
                }
            }
            SimpleMatch::CharNoCase(lo, _hi) => {
                while *pos < len && count < limit {
                    if !case_fold_eq(input.code_unit(*pos) as u32, *lo, false) {
                        break;
                    }
                    *pos += 1;
                    count += 1;
                }
            }
            SimpleMatch::CharClass { ranges, negated } => {
                if modifiers.ignore_case {
                    while *pos < len && count < limit {
                        let in_class = match_char_class(input.code_unit(*pos) as u32, ranges, true, false, false);
                        if in_class == *negated {
                            break;
                        }
                        *pos += 1;
                        count += 1;
                    }
                } else {
                    while *pos < len && count < limit {
                        let in_class = ranges.contains(input.code_unit(*pos) as u32);
                        if in_class == *negated {
                            break;
                        }
                        *pos += 1;
                        count += 1;
                    }
                }
            }
            SimpleMatch::BuiltinClass(class) => {
                while *pos < len && count < limit {
                    if !match_builtin_class(input.code_unit(*pos) as u32, *class, false) {
                        break;
                    }
                    *pos += 1;
                    count += 1;
                }
            }
            SimpleMatch::UnicodeProperty(data) => {
                while *pos < len && count < limit {
                    let cp = input.code_unit(*pos) as u32;
                    if !data.matches(cp, false) {
                        break;
                    }
                    *pos += 1;
                    count += 1;
                }
            }
            SimpleMatch::Union(..) | SimpleMatch::Not(_) => {
                while *pos < len && count < limit {
                    if !match_simple_with_modifiers(matcher, input.code_unit(*pos) as u32, modifiers) {
                        break;
                    }
                    *pos += 1;
                    count += 1;
                }
            }
        }
        count
    }

    /// Check the current input position against the ECMA-262 word-boundary
    /// assertion definition.
    /// - <https://tc39.es/ecma262/#sec-compileassertion>
    /// - <https://tc39.es/ecma262/#sec-wordcharacters>
    fn at_word_boundary(&self) -> bool {
        let uic = self.modifiers.ignore_case && self.program.unicode;
        let before = if self.pos > 0 {
            is_word_char_unicode(self.input_code_unit(self.pos - 1) as u32, uic)
        } else {
            false
        };
        let after = if self.pos < self.input_len() {
            is_word_char_unicode(self.input_code_unit(self.pos) as u32, uic)
        } else {
            false
        };
        before != after
    }

    /// Implement `BackreferenceMatcher` for a numbered capture.
    /// <https://tc39.es/ecma262/#sec-backreference-matcher>
    fn match_backref(&mut self, index: u32) -> bool {
        let start = self.registers.get(index as usize * 2).copied().unwrap_or(-1);
        let end = self.registers.get(index as usize * 2 + 1).copied().unwrap_or(-1);
        if start < 0 || end < 0 {
            // Unmatched group — backreference succeeds matching empty string (ECMA-262).
            return true;
        }
        let start = start as usize;
        let end = end as usize;
        if BUDGETED {
            self.steps += (end - start) as u64;
        }

        if self.program.unicode {
            // Unicode mode: compare code points, not code units.
            return self.match_backref_unicode(start, end);
        }

        let len = end - start;
        if self.backward {
            if self.pos < len {
                return false;
            }
            if self.modifiers.ignore_case {
                for offset in 0..len {
                    if !case_fold_eq(
                        self.input_code_unit(start + offset) as u32,
                        self.input_code_unit(self.pos - len + offset) as u32,
                        false,
                    ) {
                        return false;
                    }
                }
            } else if !self.input.ranges_equal(start, self.pos - len, len) {
                return false;
            }
            self.pos -= len;
        } else {
            if self.pos + len > self.input_len() {
                return false;
            }
            if self.modifiers.ignore_case {
                for offset in 0..len {
                    if !case_fold_eq(
                        self.input_code_unit(start + offset) as u32,
                        self.input_code_unit(self.pos + offset) as u32,
                        false,
                    ) {
                        return false;
                    }
                }
            } else if !self.input.ranges_equal(start, self.pos, len) {
                return false;
            }
            self.pos += len;
        }
        true
    }

    /// Unicode-mode backreference: compare code points instead of raw code
    /// units, matching `BackreferenceMatcher`'s Unicode-aware behavior.
    /// <https://tc39.es/ecma262/#sec-backreference-matcher>
    fn match_backref_unicode(&mut self, cap_start: usize, cap_end: usize) -> bool {
        // NB: Backward, the match ends at the current position and is compared forward from its start.
        let (match_start, match_limit) = if self.backward {
            let mut capture_length = 0;
            let mut pos = cap_start;
            while pos < cap_end {
                pos += code_point_len(true, self.input, pos);
                capture_length += 1;
            }
            let Some(match_start) = self.retreat_n_chars(self.pos, capture_length) else {
                return false;
            };
            (match_start, self.pos)
        } else {
            (self.pos, self.input_len())
        };

        let mut cap_pos = cap_start;
        let mut inp_pos = match_start;
        while cap_pos < cap_end {
            if inp_pos >= match_limit {
                return false;
            }
            let (cp_cap, cap_length) = code_point_and_len(true, self.input, cap_pos);
            let (cp_inp, inp_length) = code_point_and_len(true, self.input, inp_pos);
            let equal = if self.modifiers.ignore_case {
                case_fold_eq(cp_cap, cp_inp, true)
            } else {
                cp_cap == cp_inp
            };
            if !equal {
                return false;
            }
            cap_pos += cap_length;
            inp_pos += inp_length;
        }
        self.pos = if self.backward { match_start } else { inp_pos };
        true
    }

    /// Match a named backreference, handling duplicate named groups correctly.
    ///
    /// Per ECMA-262, when there are duplicate named capture groups (allowed in
    /// different alternatives), `\k<name>` should match the capture from the
    /// group that actually participated in the match. If none of the groups
    /// with this name participated, the backreference matches the empty string.
    /// <https://tc39.es/ecma262/#sec-backreference-matcher>
    fn match_backref_named(&mut self, name: &str) -> bool {
        // First, find a group with this name that actually captured something.
        let mut captured_index = None;
        let mut any_group_exists = false;
        for ng in &self.program.named_groups {
            if ng.name == name {
                any_group_exists = true;
                let start = self.registers.get(ng.index as usize * 2).copied().unwrap_or(-1);
                let end = self.registers.get(ng.index as usize * 2 + 1).copied().unwrap_or(-1);
                if start >= 0 && end >= 0 {
                    captured_index = Some(ng.index);
                    break;
                }
            }
        }
        if !any_group_exists {
            // No group with this name exists at all — match empty string.
            return true;
        }
        match captured_index {
            Some(index) => self.match_backref(index),
            // All groups with this name are unmatched — match empty string.
            None => true,
        }
    }
}

// -------------------------------------------------------------------
// Helper functions
// -------------------------------------------------------------------

#[inline(always)]
pub(crate) fn is_line_terminator(cp: u32) -> bool {
    matches!(cp, 0x000A | 0x000D | 0x2028 | 0x2029)
}

/// Fast path for `Canonicalize`.
///
/// In Unicode mode the ASCII shortcut matches simple case folding; in legacy
/// mode it matches the spec's older uppercasing-based canonicalization.
/// <https://tc39.es/ecma262/#sec-runtime-semantics-canonicalize-ch>
#[inline(always)]
fn case_fold(cp: u32, unicode_mode: bool) -> u32 {
    if cp < 128 {
        if unicode_mode {
            // Unicode mode: simple case folding maps uppercase to lowercase.
            if cp >= b'A' as u32 && cp <= b'Z' as u32 {
                return cp + 32;
            }
        } else {
            // Non-unicode mode: Canonicalize uses toUppercase (ECMA-262 22.2.2.7.3).
            if cp >= b'a' as u32 && cp <= b'z' as u32 {
                return cp - 32;
            }
        }
        return cp;
    }
    // Non-ASCII: call FFI which handles both modes correctly.
    libunicode_rust::character_types::simple_case_fold(cp, unicode_mode)
}

/// Whether the input from `pos` on starts with `first` and then the code units of `rest`, compared as `Char`
/// instructions compare each of them. Most attempts fail at the first code unit, so the rest is only fetched after it.
/// On a mismatch, the error is how many code units of `rest` were compared, the failed one included, as that many more
/// `Char` instructions ran. The input ending counts as a failed compare.
#[inline(always)]
fn literal_matches_at<'a, I: Input>(
    input: I,
    pos: usize,
    first: u16,
    ignore_case: bool,
    unicode_mode: bool,
    rest: impl FnOnce() -> &'a [u16],
) -> Result<(), usize> {
    let code_units_match = |actual: u16, expected: u16| {
        actual == expected || (ignore_case && case_fold_eq(u32::from(actual), u32::from(expected), unicode_mode))
    };
    if pos >= input.len() || !code_units_match(input.code_unit(pos), first) {
        return Err(0);
    }
    let rest = rest();
    let comparable = rest.len().min(input.len() - pos - 1);
    for (offset, &expected) in rest[..comparable].iter().enumerate() {
        if !code_units_match(input.code_unit(pos + 1 + offset), expected) {
            return Err(offset + 1);
        }
    }
    if comparable < rest.len() {
        return Err(comparable + 1);
    }
    Ok(())
}

/// Compare two code points for case-insensitive equality.
#[inline(always)]
pub(crate) fn case_fold_eq(a: u32, b: u32, unicode_mode: bool) -> bool {
    if a == b {
        return true;
    }
    case_fold(a, unicode_mode) == case_fold(b, unicode_mode)
}

#[inline(always)]
fn is_word_char(cp: u32) -> bool {
    matches!(cp, 0x30..=0x39 | 0x41..=0x5A | 0x61..=0x7A | 0x5F)
}

/// Check if a code point is a word character using the `WordCharacters`
/// definition, including the Unicode ignore-case extension when requested.
/// <https://tc39.es/ecma262/#sec-wordcharacters>
#[inline(always)]
fn is_word_char_unicode(cp: u32, unicode_ignore_case: bool) -> bool {
    if is_word_char(cp) {
        return true;
    }
    if unicode_ignore_case && is_word_char(case_fold(cp, true)) {
        return true;
    }
    false
}

#[inline(always)]
fn is_digit(cp: u32) -> bool {
    (0x30..=0x39).contains(&cp)
}

#[inline(always)]
fn is_whitespace(cp: u32) -> bool {
    matches!(
        cp,
        0x0009 | 0x000A | 0x000B | 0x000C | 0x000D | 0x0020 | 0x00A0 | 0x1680 | 0x2000
            ..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

/// Check if a code point falls within any of the given ranges.
#[inline(always)]
pub(crate) fn char_in_ranges(cp: u32, ranges: &[CharRange]) -> bool {
    if ranges.len() <= 8 {
        ranges.iter().any(|r| cp >= r.start && cp <= r.end)
    } else {
        ranges
            .binary_search_by(|r| {
                if cp < r.start {
                    std::cmp::Ordering::Greater
                } else if cp > r.end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    }
}

/// Whether the ASCII code point `cp` matches the character class `ranges` ignoring case, which is whether one of the
/// characters that canonicalize like `cp` is in the class.
// OPTIMIZATION: Those characters are `cp` itself, the other case of a letter, and in unicode mode U+212A KELVIN SIGN
// (folds to k) and U+017F LATIN SMALL LETTER LONG S (folds to s). Checking them directly spares building an ICU case
// closure per range for every character that misses the class.
#[inline(always)]
fn ascii_matches_char_class_ignoring_case(cp: u32, ranges: &CharRanges, unicode_mode: bool) -> bool {
    if ranges.contains(cp) {
        return true;
    }
    let lowercase = cp | 0x20;
    if !(b'a' as u32..=b'z' as u32).contains(&lowercase) {
        return false;
    }
    if ranges.contains(cp ^ 0x20) {
        return true;
    }
    unicode_mode
        && ((lowercase == b'k' as u32 && ranges.contains(0x212A))
            || (lowercase == b's' as u32 && ranges.contains(0x017F)))
}

/// Check if a code point is in a character class.
///
/// This is the VM-level realization of `CharacterSetMatcher`, including the
/// `MaybeSimpleCaseFolding` rules for ignore-case matching.
/// - <https://tc39.es/ecma262/#sec-runtime-semantics-charactersetmatcher-abstract-operation>
/// - <https://tc39.es/ecma262/#sec-maybesimplecasefolding>
#[inline(always)]
pub(crate) fn match_char_class(
    cp: u32,
    ranges: &CharRanges,
    ignore_case: bool,
    unicode_mode: bool,
    unicode_sets: bool,
) -> bool {
    if ignore_case && unicode_sets {
        // v-flag case-insensitive: check full case closure.
        // Get all case-equivalent code points and check if any falls in the ranges.
        let mut closure_buf = [0u32; 16];
        let count = libunicode_rust::character_types::get_case_closure(cp, &mut closure_buf);
        for item in closure_buf.iter().take(count) {
            let equiv = *item;
            if char_in_ranges(equiv, ranges) {
                return true;
            }
        }
        false
    } else if ignore_case {
        if cp < 0x80 {
            return ascii_matches_char_class_ignoring_case(cp, ranges, unicode_mode);
        }
        // Per ECMA-262, the character set is built from un-folded range
        // endpoints, then Canonicalize is applied to each member for
        // comparison. We must not fold the range endpoints because case
        // folding is not order-preserving.
        if ranges.contains(cp) {
            return true;
        }
        let folded = case_fold(cp, unicode_mode);
        if folded != cp && ranges.contains(folded) {
            return true;
        }
        // Canonicalize is many-to-one, so we must also check the inverse:
        // other characters that share the same canonical form as cp.
        // Always use the ICU-based range matcher which correctly handles
        // case folding outside of the ranges (e.g. U+00DF ß matches
        // [\u{1E9E}] in unicode mode, since U+1E9E folds to ß).
        ranges.iter().any(|r| {
            libunicode_rust::character_types::code_point_matches_range_ignoring_case(cp, r.start, r.end, unicode_mode)
        })
    } else {
        ranges.contains(cp)
    }
}

#[inline(always)]
pub(crate) fn match_builtin_class(cp: u32, class: BuiltinCharacterClass, unicode_ignore_case: bool) -> bool {
    match class {
        BuiltinCharacterClass::Digit => is_digit(cp),
        BuiltinCharacterClass::NonDigit => !is_digit(cp),
        BuiltinCharacterClass::Word => is_word_char_unicode(cp, unicode_ignore_case),
        BuiltinCharacterClass::NonWord => !is_word_char_unicode(cp, unicode_ignore_case),
        BuiltinCharacterClass::Whitespace => is_whitespace(cp),
        BuiltinCharacterClass::NonWhitespace => !is_whitespace(cp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_budget_covers_all_start_positions() {
        let program = Program::new();
        let mut scratch = VmScratch::new();
        let mut vm = Vm::<_, true>::new(&program, b"abc".as_slice(), 0, &mut scratch);
        vm.set_search_budget(64);
        vm.steps = 40;
        vm.reset(1);
        assert_eq!(vm.next_checkpoint, 64);
        for _ in 0..23 {
            assert_eq!(vm.step(), None);
        }
        assert_eq!(vm.step(), Some(VmResult::Interrupted));
    }

    #[test]
    fn alternative_prefix_scan_polls_for_interrupts_even_without_candidates() {
        let prefixes = AlternativePrefixes { masks: [0; 128] };
        let input = vec![b'x'; INTERRUPT_POLL_INTERVAL as usize];
        let interrupted = AtomicBool::new(true);
        set_interrupt_flag_of_this_thread(&raw const interrupted);
        let result = prefixes.next_start(input.as_slice(), 0);
        set_interrupt_flag_of_this_thread(core::ptr::null());
        assert_eq!(result, Err(LimitExceeded));
    }

    #[derive(Clone, Copy)]
    struct TemplateText;

    impl Input for TemplateText {
        fn len(self) -> usize {
            128
        }

        fn code_unit(self, pos: usize) -> u16 {
            assert_eq!(pos, 0, "a mismatch at the start rules out the match");
            u16::from(b'<')
        }
    }

    #[test]
    fn anchored_mismatch_does_not_search_the_remaining_text() {
        let mut program = Program::new();
        program.instructions = vec![
            Instruction::Save(0),
            Instruction::AssertStart { multiline: false },
            Instruction::Char(u32::from(b'M')),
            Instruction::Char(u32::from(b'!')),
            Instruction::Save(1),
            Instruction::Match,
        ];
        let hints = analyze_pattern(&program, None, None);
        assert!(!fails_hints_from(TemplateText, 0, &hints));
    }
}
