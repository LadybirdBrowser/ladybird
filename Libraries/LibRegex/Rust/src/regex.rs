/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// High-level regex API.
///
/// This is the main entry point for using the regex engine.
use crate::bytecode::{CharRange, CharRanges, NamedGroupEntry};
use crate::copy_out;
use crate::literal_alternatives::index_literal_alternatives;
use crate::vm;
use crate::vm::{
    CompactMatchList, CompactMatchPair, FindAllError, LimitExceeded, MatchPair, MatchSink,
    find_ascii_case_insensitive_code_unit, fold_ascii_for_compare, matches_ascii_case_insensitive_u16_at,
};
use crate::work_zone::with_work_zone;
use ak::Zone;
use libregex_compiler::ast::Flags;
use libregex_compiler::compiler;
use libregex_compiler::literal_hints;
use libregex_compiler::literal_hints::is_ascii_word_code_unit;
use libregex_compiler::parser;
use std::cell::RefCell;

/// A pattern that a search for literal code units finds without the VM.
enum LiteralFastPath {
    Literal(Vec<u16>),
    WordBoundaryLiteral(Vec<u16>),
    /// An alternation of literals, in source order.
    Alternatives(Box<LiteralAlternativeSearch>),
}

/// A character class can search a block of input at a time for possible starts. Build it once,
/// since find_all searches again after every match. Keep the alternatives in source order.
struct LiteralAlternativeSearch {
    literals: Vec<Vec<u16>>,
    first_code_units: CharRanges,
    shortest: usize,
}

impl LiteralAlternativeSearch {
    fn new(literals: Vec<Vec<u16>>, ignore_case: bool) -> Self {
        let shortest = literals.iter().map(Vec::len).min().unwrap_or(0);
        let mut ranges = Vec::with_capacity(literals.len());
        for literal in &literals {
            let first = u32::from(literal[0]);
            ranges.push(CharRange {
                start: first,
                end: first,
            });
            // The compiler only passes ASCII literals for case-insensitive matches.
            if ignore_case && (first as u8).is_ascii_alphabetic() {
                let other = first ^ 0x20;
                ranges.push(CharRange {
                    start: other,
                    end: other,
                });
            }
        }
        ranges.sort_unstable_by_key(|range| range.start);
        ranges.dedup();
        Self {
            literals,
            first_code_units: CharRanges::new(ranges),
            shortest,
        }
    }

    fn find_start<I: vm::Input>(&self, input: I, start: usize, end: usize) -> Option<usize> {
        if let [only] = &self.first_code_units[..] {
            input.find_code_unit(start, end, only.start as u16)
        } else {
            input.find_in_class(start, end, &self.first_code_units, false)
        }
    }

    fn match_at<I: vm::Input>(&self, input: I, pos: usize) -> Option<MatchPair> {
        let first = input.code_unit(pos);
        // Alternatives are tried in source order. Many are just one code unit long.
        for alt in &self.literals {
            if alt[0] == first && (alt.len() == 1 || input.matches_u16_at(pos, alt)) {
                return Some(MatchPair {
                    start: pos,
                    end: pos + alt.len(),
                });
            }
        }
        None
    }

    /// Case-sensitive matches with several possible first code units.
    fn find_all<I: vm::Input>(&self, input: I, mut start: usize, sink: &mut impl MatchSink) {
        let Some(last) = input.len().checked_sub(self.shortest) else {
            return;
        };
        while start <= last
            && let Some((block, mut candidates)) = input.find_block_in_class(start, &self.first_code_units)
        {
            // Use all the possible starts that the class lookup found. An earlier match
            // can cover later starts in this block and even run into the next one.
            while candidates != 0 {
                let pos = block + candidates.trailing_zeros() as usize;
                candidates &= candidates - 1;
                if pos >= start
                    && let Some(found) = self.match_at(input, pos)
                {
                    if !sink.push(found) {
                        return;
                    }
                    start = found.end;
                }
            }
            start = (block + 16).max(start);
        }
    }
}

impl LiteralFastPath {
    fn search<I: vm::Input>(&self, input: I, start: usize, flags: &Flags) -> Option<MatchPair> {
        match self {
            Self::Literal(needle) => Regex::literal_search(input, start, needle, flags),
            Self::WordBoundaryLiteral(needle) => Regex::word_boundary_literal_search(input, start, needle, flags),
            Self::Alternatives(alternatives) => Regex::literal_alt_search(input, start, alternatives, flags),
        }
    }

    fn find_all<I: vm::Input>(&self, input: I, start: usize, flags: &Flags, sink: &mut impl MatchSink) {
        let len = input.len();
        match self {
            Self::Literal(needle) => {
                vm::find_all_from(start, len, sink, |pos| Regex::literal_search(input, pos, needle, flags));
            }
            Self::WordBoundaryLiteral(needle) => vm::find_all_from(start, len, sink, |pos| {
                Regex::word_boundary_literal_search(input, pos, needle, flags)
            }),
            Self::Alternatives(alternatives) if !flags.ignore_case && alternatives.first_code_units.len() > 1 => {
                alternatives.find_all(input, start, sink);
            }
            Self::Alternatives(alternatives) => vm::find_all_from(start, len, sink, |pos| {
                Regex::literal_alt_search(input, pos, alternatives, flags)
            }),
        }
    }
}

/// A compiled regular expression.
pub struct Regex {
    /// Program for the backtracking VM (with fused loop optimizations).
    program: crate::bytecode::Program,
    flags: Flags,
    hints: vm::PatternHints,
    literal_fast_path: Option<LiteralFastPath>,
    /// Cached VM scratch space for reuse across exec calls.
    scratch: RefCell<vm::VmScratch>,
}

impl Regex {
    /// Compile a regex pattern with the given flags. If it does not compile, the result is what `error` makes of the
    /// parser error, which lives only for the call of `error`.
    pub fn compile<E>(pattern: &str, flags: Flags, error: impl FnOnce(parser::Error<'_>) -> E) -> Result<Self, E> {
        with_work_zone(|zone| {
            let source = zone.alloc_slice_from_iter(pattern.chars());
            Self::compile_in_zone(zone, source, flags).map_err(error)
        })
    }

    /// Compile a regex pattern of UTF-16 code units, in which a lone surrogate is U+FFFD (see `compile()`).
    pub fn compile_utf16<E>(
        pattern: &[u16],
        flags: Flags,
        error: impl FnOnce(parser::Error<'_>) -> E,
    ) -> Result<Self, E> {
        with_work_zone(|zone| {
            let source = Self::decode_utf16_in_zone(zone, pattern);
            Self::compile_in_zone(zone, source, flags).map_err(error)
        })
    }

    fn decode_utf16_in_zone<'z>(zone: &'z Zone, pattern: &[u16]) -> &'z [char] {
        zone.alloc_slice_from_iter(
            char::decode_utf16(pattern.iter().copied())
                .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER)),
        )
    }

    /// Check that a pattern of UTF-16 code units is valid with the given flags, without compiling it. A valid pattern
    /// compiles, unless that takes more stack than there is (see `compile_utf16()`).
    pub fn validate_utf16<E>(
        pattern: &[u16],
        flags: Flags,
        error: impl FnOnce(parser::Error<'_>) -> E,
    ) -> Result<(), E> {
        with_work_zone(|zone| {
            let source = Self::decode_utf16_in_zone(zone, pattern);
            parser::parse(zone, source, flags).map(|_| ()).map_err(error)
        })
    }

    /// Compile a regex pattern of Latin-1 code units (see `compile()`).
    pub fn compile_latin1<E>(
        pattern: &[u8],
        flags: Flags,
        error: impl FnOnce(parser::Error<'_>) -> E,
    ) -> Result<Self, E> {
        with_work_zone(|zone| {
            let source = zone.alloc_slice_from_iter(pattern.iter().map(|byte| char::from(*byte)));
            Self::compile_in_zone(zone, source, flags).map_err(error)
        })
    }

    fn compile_in_zone<'z>(zone: &'z Zone, source: &'z [char], flags: Flags) -> Result<Self, parser::Error<'z>> {
        let parsed = parser::parse(zone, source, flags)?;
        let zone_program = compiler::compile(zone, &parsed)?;
        let required_literal_hint = literal_hints::extract_required_literal_hint(zone, &parsed, flags);
        let literal_fast_path = literal_hints::extract_literal_u16(zone, &parsed, flags)
            .map(|literal| LiteralFastPath::Literal(literal.to_vec()))
            .or_else(|| {
                literal_hints::extract_word_boundary_literal_u16(zone, &parsed, flags)
                    .map(|literal| LiteralFastPath::WordBoundaryLiteral(literal.to_vec()))
            })
            .or_else(|| {
                literal_hints::extract_literal_alternatives_u16(zone, &parsed, flags).map(|alternatives| {
                    LiteralFastPath::Alternatives(Box::new(LiteralAlternativeSearch::new(
                        copy_out::literal_alternatives(alternatives),
                        flags.ignore_case,
                    )))
                })
            });

        let mut program = copy_out::program(&zone_program);
        let mut hints = vm::analyze_pattern(
            &program,
            required_literal_hint.as_ref().map(copy_out::required_literal_hint),
            literal_fast_path.is_none().then_some(&parsed),
        );
        if literal_fast_path.is_none() {
            hints.find_start_and_trailing_characters(&program);
        }
        // NB: The analysis above looks at the splits that this replaces.
        if literal_fast_path.is_none() || flags.sticky {
            index_literal_alternatives(&mut program);
        }

        Ok(Self {
            program,
            flags,
            hints,
            literal_fast_path,
            scratch: RefCell::new(vm::VmScratch::new()),
        })
    }

    /// If this pattern searches for just one code unit in a character class, give the caller
    /// that search. Neither the VM's scratch space nor a capture buffer is needed to run it.
    #[inline]
    pub fn single_code_unit_search(&self) -> Option<vm::CodeUnitSearch<'_>> {
        if self.flags.sticky || self.program.unicode || self.capture_count() != 0 {
            return None;
        }
        self.hints.single_code_unit_search()
    }

    /// Execute the regex, writing captures directly into a provided buffer.
    /// Returns a VmResult indicating match, no-match, or limit exceeded.
    /// The buffer should have `(capture_count + 1) * 2` i32 slots.
    /// On match, captures are written as pairs of (start, end) i32 values.
    pub fn exec_into(&self, input: &[u16], start: usize, out: &mut [i32]) -> vm::VmResult {
        self.exec_into_input(input, start, out)
    }

    pub fn exec_into_latin1(&self, input: &[u8], start: usize, out: &mut [i32]) -> vm::VmResult {
        self.exec_into_input(input, start, out)
    }

    pub(crate) fn exec_into_input<I: vm::Input>(&self, input: I, start: usize, out: &mut [i32]) -> vm::VmResult {
        if self.flags.sticky {
            let scratch = &mut *self.scratch.borrow_mut();
            return vm::execute_anchored_into_with_scratch(&self.program, input, start, &self.hints, out, scratch);
        }

        // NB: Literal searches never hit the step limit.
        if let Some(literal_fast_path) = &self.literal_fast_path {
            return vm::write_whole_match(literal_fast_path.search(input, start, &self.flags), out);
        }
        let scratch = &mut *self.scratch.borrow_mut();
        vm::execute_into_with_scratch(&self.program, input, start, &self.hints, out, scratch)
    }

    /// Test whether the regex matches anywhere in the input.
    pub fn test(&self, input: &[u16], start: usize) -> vm::VmResult {
        self.test_input(input, start)
    }

    pub fn instruction_count(&self) -> usize {
        self.program.instructions.len()
    }

    /// Limits VM steps across all candidate positions. Exhausting the budget interrupts the search.
    /// Returns the result, and the number of steps taken.
    pub fn test_with_budget(&self, input: &[u16], start: usize, budget: u64) -> (vm::VmResult, u64) {
        let mut scratch = self.scratch.borrow_mut();
        vm::test_with_budget(
            &self.program,
            input,
            start,
            &self.hints,
            &mut scratch,
            self.flags.sticky,
            budget,
        )
    }

    pub fn test_latin1(&self, input: &[u8], start: usize) -> vm::VmResult {
        self.test_input(input, start)
    }

    pub(crate) fn test_input<I: vm::Input>(&self, input: I, start: usize) -> vm::VmResult {
        if self.flags.sticky {
            let mut out = [-1i32; 2];
            let scratch = &mut *self.scratch.borrow_mut();
            return vm::execute_anchored_into_with_scratch(&self.program, input, start, &self.hints, &mut out, scratch);
        }

        if let Some(literal_fast_path) = &self.literal_fast_path {
            return literal_fast_path.search(input, start, &self.flags).is_some().into();
        }
        // Reuse cached scratch space for the VM. Only need group 0 for test().
        let mut out = [-1i32; 2];
        let scratch = &mut *self.scratch.borrow_mut();
        vm::execute_into_with_scratch(&self.program, input, start, &self.hints, &mut out, scratch)
    }

    /// Fast literal substring search for whole-pattern literal fast paths.
    fn literal_search<I: vm::Input>(input: I, start: usize, needle: &[u16], flags: &Flags) -> Option<MatchPair> {
        if needle.is_empty() {
            // Empty pattern matches at start position.
            return Some(MatchPair { start, end: start });
        }

        if flags.ignore_case {
            let needle_len = needle.len();
            if start + needle_len > input.len() {
                return None;
            }
            if needle.iter().all(|ch| *ch <= 0x7F) {
                let first = needle[0];
                let mut pos = start;
                let end = input.len() - needle_len + 1;
                while pos < end {
                    let next = if u8::try_from(first).is_ok_and(|first| first.is_ascii_alphabetic()) {
                        find_ascii_case_insensitive_code_unit(input, pos, end, first)
                    } else {
                        input.find_code_unit(pos, end, first)
                    };
                    pos = next?;
                    if matches_ascii_case_insensitive_u16_at(input, pos, needle) {
                        return Some(MatchPair {
                            start: pos,
                            end: pos + needle_len,
                        });
                    }
                    pos += 1;
                }
                return None;
            }
            // Non-ASCII case-insensitive literals fall back to linear scan with
            // full case folding.
            'outer: for pos in start..=input.len() - needle_len {
                for (j, expected) in needle.iter().enumerate() {
                    if !vm::case_fold_eq(
                        input.code_unit(pos + j) as u32,
                        *expected as u32,
                        flags.unicode || flags.unicode_sets,
                    ) {
                        continue 'outer;
                    }
                }
                return Some(MatchPair {
                    start: pos,
                    end: pos + needle_len,
                });
            }
            return None;
        }

        // Case-sensitive: use fast first-character scan + verify.
        let first = needle[0];
        let needle_len = needle.len();
        if start + needle_len > input.len() {
            return None;
        }
        let mut pos = start;
        let end = input.len() - needle_len + 1;
        while pos < end {
            // Bulk scan for first character.
            pos = input.find_code_unit(pos, end, first)?;
            // Verify rest of needle.
            if input.matches_u16_at(pos, needle) {
                return Some(MatchPair {
                    start: pos,
                    end: pos + needle_len,
                });
            }
            pos += 1;
        }
        None
    }

    fn word_boundary_literal_search<I: vm::Input>(
        input: I,
        start: usize,
        needle: &[u16],
        flags: &Flags,
    ) -> Option<MatchPair> {
        let mut pos = start;
        while pos < input.len() {
            let found = Self::literal_search(input, pos, needle, flags)?;
            if has_ascii_word_boundaries_at(input, found.start, found.end) {
                return Some(found);
            }
            pos = found.start + 1;
        }
        None
    }

    /// Fast literal alternation search: find the first matching alternative.
    /// Alternatives are in source order to preserve ECMAScript leftmost-first semantics.
    fn literal_alt_search<I: vm::Input>(
        input: I,
        start: usize,
        alternatives: &LiteralAlternativeSearch,
        flags: &Flags,
    ) -> Option<MatchPair> {
        let min_alt_len = alternatives.shortest;
        if min_alt_len == 0 || start > input.len() || min_alt_len > input.len() - start {
            return None;
        }
        let end = input.len() - min_alt_len + 1;
        if flags.ignore_case {
            return Self::literal_alt_search_ascii_ignore_case(input, start, end, alternatives);
        }

        let mut pos = start;
        while pos < end {
            pos = alternatives.find_start(input, pos, end)?;
            if let Some(found) = alternatives.match_at(input, pos) {
                return Some(found);
            }
            pos += 1;
        }
        None
    }

    fn literal_alt_search_ascii_ignore_case<I: vm::Input>(
        input: I,
        start: usize,
        end: usize,
        alternatives: &LiteralAlternativeSearch,
    ) -> Option<MatchPair> {
        let alts = &alternatives.literals;
        let min_alt_len = alternatives.shortest;

        // OPTIMIZATION: Most candidates differ from every alternative within a few code units, as the < of most tags
        //               does from /<script|<style|<link/i, so the code units of the alternatives at each of the first
        //               few places after the first are kept as sets too, and a candidate with a code unit that is in
        //               none of them at its place is passed over without a look at each alternative.
        const CHECKED_PLACES: usize = 3;
        let checked_places = (min_alt_len - 1).min(CHECKED_PLACES);
        let mut code_units_at_places = [[false; 128]; CHECKED_PLACES];
        let has_code_units_at_places = checked_places > 0
            && alts
                .iter()
                .all(|alt| alt[1..=checked_places].iter().all(|&unit| unit <= 0x7F));
        if has_code_units_at_places {
            for alt in alts {
                for (place, code_units) in code_units_at_places.iter_mut().enumerate().take(checked_places) {
                    code_units[fold_ascii_for_compare(alt[place + 1]) as usize] = true;
                }
            }
        }

        let mut pos = start;
        while pos < end {
            pos = alternatives.find_start(input, pos, end)?;

            if has_code_units_at_places {
                // NB: The shortest alternative fits at the candidate, so the candidate has these code units after it.
                let differs = (0..checked_places).any(|place| {
                    let code_unit = input.code_unit(pos + 1 + place);
                    code_unit > 0x7F || !code_units_at_places[place][fold_ascii_for_compare(code_unit) as usize]
                });
                if differs {
                    pos += 1;
                    continue;
                }
            }

            let folded_first_code_unit = fold_ascii_for_compare(input.code_unit(pos));
            for alt in alts {
                if fold_ascii_for_compare(alt[0]) != folded_first_code_unit {
                    continue;
                }
                let alt_len = alt.len();
                if pos + alt_len > input.len() {
                    continue;
                }
                if matches_ascii_case_insensitive_u16_at(input, pos, alt) {
                    return Some(MatchPair {
                        start: pos,
                        end: pos + alt_len,
                    });
                }
            }
            pos += 1;
        }
        None
    }

    /// Get the number of capture groups (not counting group 0).
    pub fn capture_count(&self) -> u32 {
        self.program.capture_count
    }

    /// Get the named capture groups (in order of appearance in the pattern).
    pub fn named_groups(&self) -> &[NamedGroupEntry] {
        &self.program.named_groups
    }

    /// Find the non-overlapping matches starting from `start`, appending them to `matches`.
    pub fn find_all(
        &self,
        input: &[u16],
        start: usize,
        matches: &mut Vec<CompactMatchPair>,
    ) -> Result<(), FindAllError> {
        self.find_all_compact(input, start, matches)
    }

    pub fn find_all_latin1(
        &self,
        input: &[u8],
        start: usize,
        matches: &mut Vec<CompactMatchPair>,
    ) -> Result<(), FindAllError> {
        self.find_all_compact(input, start, matches)
    }

    fn find_all_compact<I: vm::Input>(
        &self,
        input: I,
        start: usize,
        matches: &mut Vec<CompactMatchPair>,
    ) -> Result<(), FindAllError> {
        let mut sink = CompactMatchList {
            matches,
            offsets_fit: true,
        };
        let result = self.find_all_input(input, start, &mut sink);
        if !sink.offsets_fit {
            return Err(FindAllError::OffsetOutOfRange);
        }
        result.map_err(|LimitExceeded| FindAllError::LimitExceeded)
    }

    pub(crate) fn find_all_input<I: vm::Input>(
        &self,
        input: I,
        start: usize,
        sink: &mut impl MatchSink,
    ) -> Result<(), LimitExceeded> {
        // NB: Literal searches never hit the step limit.
        if let Some(literal_fast_path) = &self.literal_fast_path {
            literal_fast_path.find_all(input, start, &self.flags, sink);
            return Ok(());
        }
        // Use the VM-internal find_all loop which reuses a single VM across matches.
        let scratch = &mut *self.scratch.borrow_mut();
        vm::find_all_with_scratch(&self.program, input, start, &self.hints, sink, scratch)
    }
}

#[inline(always)]
fn has_ascii_word_boundaries_at<I: vm::Input>(input: I, match_start: usize, match_end: usize) -> bool {
    let left_is_word = match_start > 0 && is_ascii_word_code_unit(input.code_unit(match_start - 1));
    let right_is_word = match_end < input.len() && is_ascii_word_code_unit(input.code_unit(match_end));
    !left_is_word && !right_is_word
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(ignore_case: bool, input: &str, start: usize) -> Option<[usize; 2]> {
        let alts: Vec<Vec<u16>> = ["cat", "dog"].iter().map(|alt| alt.encode_utf16().collect()).collect();
        let flags = Flags {
            ignore_case,
            ..Flags::default()
        };
        let alts = LiteralAlternativeSearch::new(alts, ignore_case);
        let utf16: Vec<u16> = input.encode_utf16().collect();
        let found = Regex::literal_alt_search(utf16.as_slice(), start, &alts, &flags);
        if input.is_ascii() {
            assert_eq!(found, Regex::literal_alt_search(input.as_bytes(), start, &alts, &flags));
        }
        found.map(|found| [found.start, found.end])
    }

    #[test]
    fn a_budget_bounds_one_search_and_resets_for_the_next() {
        for pattern in ["z", "a+z", "a+?z", "(a+)\\1z", "(?=a+z)"] {
            let regex = Regex::compile(pattern, Flags::default(), |_| ()).unwrap();
            let units: Vec<_> = ("a".repeat(128) + "z").encode_utf16().collect();
            assert_eq!(regex.test_with_budget(&units, 0, 100).0, vm::VmResult::Interrupted);
            assert_eq!(regex.test_with_budget(&units, 0, 50_000).0, vm::VmResult::Match);
            assert_eq!(regex.test(&units, 0), vm::VmResult::Match);
        }
    }

    #[test]
    fn greedy_repetition_counts_toward_the_search_budget() {
        let regex = Regex::compile("^a+!$", Flags::default(), |_| ()).unwrap();
        let units: Vec<_> = ("a".repeat(49_980) + "!").encode_utf16().collect();
        let (result, steps) = regex.test_with_budget(&units, 0, 50_000);
        assert_eq!(result, vm::VmResult::Match);
        assert!((49_980..50_000).contains(&steps), "{steps}");
        assert_eq!(regex.test_with_budget(&units, 0, steps).0, vm::VmResult::Interrupted);
    }

    #[test]
    fn literal_alternation_rejects_out_of_range_start() {
        for ignore_case in [false, true] {
            assert_eq!(search(ignore_case, "a dog", usize::MAX), None);
            assert_eq!(search(ignore_case, "a dog", 6), None);
        }
    }

    #[test]
    fn literal_alternation_matches_at_last_valid_position() {
        for ignore_case in [false, true] {
            assert_eq!(search(ignore_case, "a dog", 2), Some([2, 5]));
            assert_eq!(search(ignore_case, "a dog", 3), None);
        }
    }

    #[test]
    fn literal_alternation_searches_across_blocks() {
        for offset in 0..40 {
            let prefix = ".".repeat(offset);
            let input = format!("{prefix}cartDogcat");
            assert_eq!(search(true, &input, 0), Some([offset + 4, offset + 7]));
            assert_eq!(search(false, &input, 0), Some([offset + 7, offset + 10]));
            assert_eq!(
                search(false, &format!("{prefix}ţatdog"), 0),
                Some([offset + 3, offset + 6])
            );
        }
    }

    #[test]
    fn literal_alternation_skips_overlapping_starts_across_blocks() {
        let regex = Regex::compile("abc|ab|bc|b", Flags::default(), |_| ()).unwrap();
        for padding in 0..40 {
            let input = format!("b{}abcbab", ".".repeat(padding));
            let utf16: Vec<_> = input.encode_utf16().collect();
            let mut matches = Vec::new();
            regex.find_all_latin1(input.as_bytes(), 1, &mut matches).unwrap();
            let start = 1 + padding;
            let offsets: Vec<_> = matches.iter().map(|m| (m.start(), m.end())).collect();
            assert_eq!(
                offsets,
                [(start, start + 3), (start + 3, start + 4), (start + 4, start + 6)]
            );
            let mut wide_matches = Vec::new();
            regex.find_all(&utf16, 1, &mut wide_matches).unwrap();
            assert_eq!(matches, wide_matches);
        }
    }

    #[test]
    fn literal_alternation_matches_non_ascii_starts_in_the_last_block() {
        let regex = Regex::compile("日月|☃", Flags::default(), |_| ()).unwrap();
        let input: Vec<_> = "..................日☃日月☃".encode_utf16().collect();
        let mut matches = Vec::new();
        regex.find_all(&input, 0, &mut matches).unwrap();
        let offsets: Vec<_> = matches.iter().map(|m| (m.start(), m.end())).collect();
        assert_eq!(offsets, [(19, 20), (20, 22), (22, 23)]);
    }

    #[test]
    fn literal_alternation_with_shared_first_code_unit_ignores_case() {
        let alts: Vec<Vec<u16>> = ["<script", "<style"]
            .iter()
            .map(|alt| alt.encode_utf16().collect())
            .collect();
        let flags = Flags {
            ignore_case: true,
            ..Flags::default()
        };
        let alts = LiteralAlternativeSearch::new(alts, true);
        let search = |input: &str, start: usize| {
            let utf16: Vec<u16> = input.encode_utf16().collect();
            let from_utf16 =
                Regex::literal_alt_search(utf16.as_slice(), start, &alts, &flags).map(|found| [found.start, found.end]);
            let from_latin1 =
                Regex::literal_alt_search(input.as_bytes(), start, &alts, &flags).map(|found| [found.start, found.end]);
            assert_eq!(from_utf16, from_latin1);
            from_utf16
        };
        assert_eq!(search("<li><b>a < b</b><STYLE>", 0), Some([16, 22]));
        assert_eq!(search("<li><Script><style>", 5), Some([12, 18]));
        assert_eq!(search("<li><scrip", 0), None);
        assert_eq!(search("<<style", 0), Some([1, 7]));
    }
}
