/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bytecode instruction set for the regex VM.
//!
//! This is an implementation artifact for the matcher closures described in
//! ECMA-262 Pattern Semantics.
//!
//! Spec:
//! - <https://tc39.es/ecma262/#sec-pattern-semantics>
//! - <https://tc39.es/ecma262/#sec-compilepattern>
//!
//! Instructions are compact and operate on a virtual machine with:
//! - A current position in the input string
//! - A set of registers for capture group positions
//! - A backtrack stack for saving/restoring state

pub use crate::literal_alternatives::LiteralAlternatives;
pub use libunicode_rust::character_types::PropertyKind;
pub use libunicode_rust::character_types::ResolvedProperty;

use ak::unicode_utils::code_point_to_utf16;
use libunicode_rust::character_types;

/// A named capture group mapping derived from the pattern's named captures.
/// <https://tc39.es/ecma262/#sec-parsepattern>
#[derive(Debug, Clone)]
pub struct NamedGroupEntry {
    pub name: String,
    pub index: u32,
}

/// A compiled regex program.
///
/// Spec model: the internal matcher produced by `CompilePattern`.
/// <https://tc39.es/ecma262/#sec-compilepattern>
#[derive(Debug, Clone)]
pub struct Program {
    /// The bytecode instructions.
    pub instructions: Vec<Instruction>,
    /// Number of capture groups (not counting group 0).
    pub capture_count: u32,
    /// Total number of registers needed (2 per capture group + 2 for group 0).
    pub register_count: u32,
    /// Whether Unicode mode is enabled (affects surrogate pair decoding).
    pub unicode: bool,
    /// Whether v-flag (unicode sets) mode is enabled.
    pub unicode_sets: bool,
    /// Base ignore_case flag from pattern flags.
    pub ignore_case: bool,
    /// Base multiline flag from pattern flags.
    pub multiline: bool,
    /// Base dot_all flag from pattern flags.
    pub dot_all: bool,
    /// Named capture groups (name → group index).
    pub named_groups: Vec<NamedGroupEntry>,

    // The data of the instructions that do not fit in an instruction. An instruction refers to its data by its index in
    // one of these tables, so that each instruction is as small as the most common instructions.
    /// The code units of `Literal` instructions after their first.
    pub literals: Vec<u16>,
    /// The character classes of `CharClass` instructions.
    pub classes: Vec<CharRanges>,
    /// The properties of `UnicodeProperty` instructions.
    pub unicode_properties: Vec<UnicodePropertyData>,
    /// The matchers of `SimpleMatch` instructions.
    pub matchers: Vec<SimpleMatch>,
    /// The group names of `BackrefNamed` instructions.
    pub backref_names: Vec<String>,
    /// The data of `RepeatCheck` instructions.
    pub repeat_checks: Vec<RepeatCheck>,
    /// The data of `StringPropertyMatch` instructions.
    pub string_properties: Vec<StringProperty>,
    /// The data of `GreedyLoop` and `LazyLoop` instructions.
    pub loops: Vec<SimpleLoop>,
    /// The data of `LiteralAlternatives` instructions.
    pub literal_alternatives: Vec<LiteralAlternatives>,
}

/// A single bytecode instruction in Ladybird's concrete implementation of the
/// abstract matchers from ECMA-262 Pattern Semantics.
/// <https://tc39.es/ecma262/#sec-pattern-semantics>
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    /// Match a single character (u32 code point, supports WTF-16 lone surrogates).
    Char(u32),

    /// Match a single character, case-insensitive (u32 code points).
    CharNoCase(u32, u32),

    /// Match the run of literal code units of `first` and then `Program::literals[rest_start..rest_start + rest_len]`,
    /// as the `Char` instructions of each code unit would, which compare under case folding if `ignore_case` is set.
    /// The first code unit is in the instruction, as most attempts to match a literal fail at it.
    Literal {
        first: u16,
        ignore_case: bool,
        rest_start: u32,
        rest_len: u32,
    },

    /// Match any character (`.`). If `dot_all` is true, matches newlines too.
    AnyChar { dot_all: bool },

    /// Match a character in the set of ranges `Program::classes[class]`. `negated` inverts the match.
    CharClass { class: u32, negated: bool },

    /// Match a built-in character class (\d, \w, \s and negations).
    BuiltinClass(BuiltinCharacterClass),

    /// Match the Unicode property `Program::unicode_properties[index]`.
    UnicodeProperty(u32),

    /// Match a character with `Program::matchers[index]`, for the classes that no other instruction matches.
    SimpleMatch(u32),

    /// Unconditional jump to target instruction.
    Jump(u32),

    /// Split execution: try `prefer` first, backtrack to `other`.
    /// This is the fundamental backtracking primitive.
    Split { prefer: u32, other: u32 },

    /// Try the alternatives of `Program::literal_alternatives[index]` that can start with the current character.
    LiteralAlternatives(u32),

    /// Save current input position to register `reg`.
    Save(u32),

    /// Clear `count` registers from register `first` on to -1 (no match).
    ClearRegisters { first: u32, count: u32 },

    /// Assert start of input (or line if multiline).
    AssertStart { multiline: bool },

    /// Assert end of input (or line if multiline).
    AssertEnd { multiline: bool },

    /// Assert word boundary.
    AssertWordBoundary,

    /// Assert non-word boundary.
    AssertNonWordBoundary,

    /// Match succeeded.
    Match,

    /// Fail — force backtrack.
    Fail,

    /// Backreference: match the same string as capture group `index`.
    Backref(u32),

    /// Named backreference, to the group named `Program::backref_names[index]`.
    BackrefNamed(u32),

    /// Begin a repetition counter at register `counter_reg`.
    /// Sets the register to 0.
    RepeatStart { counter_reg: u32 },

    /// End a repetition: count it, then jump to `body` for another one if there are fewer than min, fall through if
    /// there are max, and try both otherwise. Fails if the repetition was empty and there were min without it.
    /// The bounds of the check are `Program::repeat_checks[check]`.
    RepeatCheck { check: u32, body: u32 },

    /// Lookahead/lookbehind assertion.
    /// `positive`: whether match must succeed or fail.
    /// `forward`: lookahead (true) or lookbehind (false).
    /// `body`: start of the assertion body.
    /// `end`: instruction after the assertion.
    LookStart { positive: bool, forward: bool, end: u32 },

    /// End of a lookaround body. Signals success of the assertion sub-match.
    LookEnd,

    /// Push modifier flags onto the modifier stack.
    PushModifiers {
        ignore_case: Option<bool>,
        multiline: Option<bool>,
        dot_all: Option<bool>,
    },

    /// Pop modifier flags from the modifier stack.
    PopModifiers,

    /// No-op, used as a placeholder during compilation.
    Nop,

    /// Atomically match one string from the Unicode string property `Program::string_properties[index]`.
    /// Tries multi-codepoint strings first (longest match wins), then falls
    /// back to single-codepoint UnicodeProperty match. Does not create
    /// backtrack points -- once a match is found, it's committed.
    StringPropertyMatch(u32),

    /// Progress check: save position at `reg`, fail if no progress since last visit.
    /// Used to prevent infinite loops in zero-width quantifier bodies.
    /// Backtracking takes back the captures of an empty repetition, per ECMA-262 RepeatMatcher step 2.b.
    ProgressCheck(u32),

    /// Greedy loop for simple character matchers.
    /// Greedily consumes as many matching characters as possible, then pushes a
    /// single backtrack state. On backtrack, gives up one character at a time.
    /// This avoids per-iteration Split/backtrack overhead for simple quantifiers.
    /// The loop is `Program::loops[index]`. `same_matcher_suffix` tells if the loop has a `same_matcher_suffix_min`,
    /// so that a backtrack into the loop looks at the table only then.
    GreedyLoop { index: u32, same_matcher_suffix: bool },

    /// Lazy loop for simple character matchers.
    /// Tries to match as few characters as possible, then on backtrack consumes one more.
    /// The loop is `Program::loops[index]`.
    LazyLoop(u32),
}

// A program is mostly instructions, so their size is most of the memory of a regex.
const _: () = assert!(size_of::<Instruction>() == 12);

/// The data of a `RepeatCheck` instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatCheck {
    pub counter_reg: u32,
    /// Holds where the repetition started, if it can be empty.
    pub progress_reg: Option<u32>,
    pub min: u32,
    pub max: Option<u32>,
    pub greedy: bool,
}

/// The data of a `StringPropertyMatch` instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringProperty {
    /// Multi-codepoint strings, sorted longest first and packed as:
    /// [len, cp0, cp1, ..., len, cp0, ...]
    pub strings: Box<[u32]>,
    /// Fallback for single-codepoint matches.
    pub property: UnicodePropertyData,
}

/// The data of a `GreedyLoop` or `LazyLoop` instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleLoop {
    pub matcher: SimpleMatch,
    pub min: u32,
    pub max: Option<u32>,
    /// The sum of the minimum counts of the loops right after this one that match with the same matcher, if one of
    /// them has a minimum count, so a greedy loop can give back that suffix in one step.
    pub same_matcher_suffix_min: Option<u32>,
}

/// Data for a Unicode property match instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnicodePropertyData {
    property: ResolvedProperty,
    negated: bool,
    unicode_sets: bool,
    /// Bitmaps that spare the property lookups for most characters of most inputs.
    ascii_matches: u128,
    ascii_matches_ignoring_case: u128,
}

impl UnicodePropertyData {
    pub fn new(property: ResolvedProperty, negated: bool, unicode_sets: bool) -> Self {
        let mut data = Self {
            property,
            negated,
            unicode_sets,
            ascii_matches: 0,
            ascii_matches_ignoring_case: 0,
        };
        for code_point in 0..0x80 {
            data.ascii_matches |= u128::from(data.look_up(code_point)) << code_point;
        }
        for code_point in 0..0x80 {
            data.ascii_matches_ignoring_case |= u128::from(data.matches_ignoring_case(code_point)) << code_point;
        }
        data
    }

    /// Whether `code_point` matches, where `ignore_case` is only for patterns in Unicode mode.
    #[inline(always)]
    pub fn matches(&self, code_point: u32, ignore_case: bool) -> bool {
        if !ignore_case {
            return self.matches_respecting_case(code_point);
        }
        if code_point < 0x80 {
            return self.ascii_matches_ignoring_case & (1 << code_point) != 0;
        }
        self.matches_ignoring_case(code_point)
    }

    #[inline(always)]
    fn matches_respecting_case(&self, code_point: u32) -> bool {
        if code_point < 0x80 {
            return self.ascii_matches & (1 << code_point) != 0;
        }
        self.look_up(code_point)
    }

    /// <https://tc39.es/ecma262/#sec-maybesimplecasefolding>
    fn matches_ignoring_case(&self, code_point: u32) -> bool {
        // With the v flag, a negated property is complemented after case folding, so no case-equivalent of a match has
        // the property. Otherwise, one case-equivalent in the set of the escape is enough.
        let all_case_equivalents_must_match = self.negated && self.unicode_sets;
        let matches = self.matches_respecting_case(code_point);
        if matches != all_case_equivalents_must_match {
            return matches;
        }

        let mut closure = [0; 16];
        let count = character_types::get_case_closure(code_point, &mut closure);
        let mut case_equivalents = closure[..count].iter();
        if all_case_equivalents_must_match {
            case_equivalents.all(|&equivalent| self.matches_respecting_case(equivalent))
        } else {
            case_equivalents.any(|&equivalent| self.matches_respecting_case(equivalent))
        }
    }

    #[inline(always)]
    fn look_up(&self, code_point: u32) -> bool {
        character_types::resolved_property_matches(code_point, self.property) != self.negated
    }
}

/// A simple character matcher for optimized greedy/lazy loops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimpleMatch {
    /// Any character (`.`), with dot_all flag.
    AnyChar { dot_all: bool },
    /// A single character.
    Char(u32),
    /// Case-insensitive character.
    CharNoCase(u32, u32),
    /// Character class (set of ranges), negated flag.
    CharClass { ranges: CharRanges, negated: bool },
    /// Built-in class (\d, \w, \s, etc.)
    BuiltinClass(BuiltinCharacterClass),
    /// Unicode property (\p{...}, \P{...}).
    UnicodeProperty(Box<UnicodePropertyData>),
    /// Union of two matchers: matches if either alternative matches.
    Union(Box<SimpleMatch>, Box<SimpleMatch>),
    /// Matches any character that the matcher does not.
    Not(Box<SimpleMatch>),
}

/// The ranges of a character class, sorted, with its ASCII members in a bitmap that spares the search through the
/// ranges for most characters of most inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharRanges {
    ranges: Vec<CharRange>,
    // The low nibble selects a byte and the high nibble selects a bit in that byte.
    // This lets a byte shuffle look up sixteen characters at once.
    ascii: [u8; 16],
}

impl CharRanges {
    pub fn new(ranges: Vec<CharRange>) -> Self {
        let mut ascii = [0u8; 16];
        for range in &ranges {
            for code_point in range.start..=range.end.min(0x7F) {
                ascii[(code_point % 16) as usize] |= 1 << (code_point / 16);
            }
        }
        Self { ranges, ascii }
    }

    /// The ranges of a builtin class without the u and v flags.
    pub(crate) fn of_builtin_class(class: BuiltinCharacterClass) -> Self {
        let ranges = libregex_compiler::compiler::builtin_class_ranges(class);
        Self::new(
            ranges
                .iter()
                .map(|range| CharRange {
                    start: range.start,
                    end: range.end,
                })
                .collect(),
        )
    }

    /// Whether `code_point` is in one of the ranges.
    #[inline(always)]
    pub fn contains(&self, code_point: u32) -> bool {
        if code_point < 0x80 {
            return self.ascii[(code_point % 16) as usize] & (1 << (code_point / 16)) != 0;
        }
        crate::vm::char_in_ranges(code_point, &self.ranges)
    }

    /// The first code unit that matches the class.
    #[inline(always)]
    pub(crate) fn find<T: Copy + Into<u16>>(&self, units: &[T], negated: bool) -> Option<usize> {
        if units.len() < 16 {
            return units
                .iter()
                .position(|&unit| self.contains(u32::from(unit.into())) != negated);
        }
        self.find_block(units, negated)
            .map(|(offset, mask)| offset + mask.trailing_zeros() as usize)
    }

    /// A block with the first match and the mask of all matches in it.
    #[inline(always)]
    pub(crate) fn find_block<T: Copy + Into<u16>>(&self, units: &[T], negated: bool) -> Option<(usize, u16)> {
        let Some(last) = units.len().checked_sub(16) else {
            let hits = self.matches_at_start(units, negated);
            return (hits != 0).then_some((0, hits));
        };
        let mut offset = 0;
        loop {
            // NB: The final block can overlap its predecessor.
            let block = units[offset..].first_chunk().expect("the offset is at most len - 16");
            let matches = self.matches_in_block(block, negated);
            if matches != 0 {
                return Some((offset, matches));
            }
            if offset == last {
                return None;
            }
            offset = (offset + 16).min(last);
        }
    }

    /// Which of the first 16 code units match the class, with the first unit in the lowest bit.
    #[inline(always)]
    pub(crate) fn matches_at_start<T: Copy + Into<u16>>(&self, units: &[T], negated: bool) -> u16 {
        match units.first_chunk() {
            Some(block) => self.matches_in_block(block, negated),
            None => units.iter().enumerate().fold(0, |matches, (lane, &unit)| {
                matches | u16::from(self.contains(u32::from(unit.into())) != negated) << lane
            }),
        }
    }

    #[inline(always)]
    fn matches_in_block<T: Copy + Into<u16>>(&self, block: &[T; 16], negated: bool) -> u16 {
        // Saturate non-Latin-1 code units so their low bytes can't match an ASCII character.
        let bytes = block.map(|unit| unit.into().min(0xff) as u8);
        let (mut members, mut non_ascii) = self.ascii_members(&bytes);
        // OPTIMIZATION: In an ASCII class, the other units never need a search through the ranges.
        if self.last().is_some_and(|range| range.end >= 0x80) {
            while non_ascii != 0 {
                let lane = non_ascii.trailing_zeros();
                let code_point = u32::from(block[lane as usize].into());
                members |= u16::from(crate::vm::char_in_ranges(code_point, &self.ranges)) << lane;
                non_ascii &= non_ascii - 1;
            }
        }
        if negated { !members } else { members }
    }

    /// Which bytes are ASCII members of the class, and which are not ASCII.
    #[cfg(all(target_arch = "x86_64", target_feature = "ssse3"))]
    #[inline(always)]
    fn ascii_members(&self, bytes: &[u8; 16]) -> (u16, u16) {
        use core::arch::x86_64::*;

        // SAFETY: SSSE3 is enabled. The bitmap and `bytes` each hold 16 bytes.
        unsafe {
            let table = _mm_loadu_si128(self.ascii.as_ptr().cast());
            let bits = _mm_setr_epi8(1, 2, 4, 8, 16, 32, 64, -128, 0, 0, 0, 0, 0, 0, 0, 0);
            let input = _mm_loadu_si128(bytes.as_ptr().cast());
            // PSHUFB yields zero for a non-ASCII byte, which makes it no member.
            let masks = _mm_shuffle_epi8(table, input);
            let high = _mm_and_si128(_mm_srli_epi16::<4>(input), _mm_set1_epi8(15));
            let selected = _mm_and_si128(masks, _mm_shuffle_epi8(bits, high));
            let absent = _mm_movemask_epi8(_mm_cmpeq_epi8(selected, _mm_setzero_si128())) as u16;
            (!absent, _mm_movemask_epi8(input) as u16)
        }
    }

    /// Which bytes are ASCII members of the class, and which are not ASCII.
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    #[inline(always)]
    fn ascii_members(&self, bytes: &[u8; 16]) -> (u16, u16) {
        use core::arch::aarch64::*;

        // SAFETY: NEON is enabled. Each load reads a 16-byte array.
        unsafe {
            let table = vld1q_u8(self.ascii.as_ptr());
            let input = vld1q_u8(bytes.as_ptr());
            let masks = vqtbl1q_u8(table, vandq_u8(input, vdupq_n_u8(15)));
            // A non-ASCII unit shifts the bit out of the byte, even after saturation.
            let high = vreinterpretq_s8_u8(vshrq_n_u8::<4>(input));
            let members = vtstq_u8(masks, vshlq_u8(vdupq_n_u8(1), high));
            let non_ascii = vcgeq_u8(input, vdupq_n_u8(0x80));
            // Keep one bit of each lane, and add up the lanes of each half and mask.
            let lane_bits = vld1q_u8([1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128].as_ptr());
            let sums = vpaddq_u8(vandq_u8(members, lane_bits), vandq_u8(non_ascii, lane_bits));
            let sums = vpaddq_u8(sums, sums);
            let sums = vreinterpretq_u16_u8(vpaddq_u8(sums, sums));
            (vgetq_lane_u16::<0>(sums), vgetq_lane_u16::<1>(sums))
        }
    }

    /// Which bytes are ASCII members of the class, and which are not ASCII.
    #[cfg(not(any(
        all(target_arch = "x86_64", target_feature = "ssse3"),
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    #[inline(always)]
    fn ascii_members(&self, bytes: &[u8; 16]) -> (u16, u16) {
        let mut masks = (0, 0);
        for (lane, &byte) in bytes.iter().enumerate() {
            masks.0 |= u16::from(byte < 0x80 && self.contains(u32::from(byte))) << lane;
            masks.1 |= u16::from(byte >= 0x80) << lane;
        }
        masks
    }

    pub fn into_vec(self) -> Vec<CharRange> {
        self.ranges
    }
}

impl core::ops::Deref for CharRanges {
    type Target = [CharRange];

    fn deref(&self) -> &[CharRange] {
        &self.ranges
    }
}

/// A character range for CharClass instructions (u32 code points).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharRange {
    pub start: u32,
    pub end: u32,
}

/// Re-export for use by the compiler and VM.
pub use libregex_compiler::ast::BuiltinCharacterClass;

impl Default for Program {
    fn default() -> Self {
        Self::new()
    }
}

impl Program {
    pub fn new() -> Self {
        Self {
            instructions: Vec::new(),
            capture_count: 0,
            register_count: 2, // group 0 always exists
            unicode: false,
            unicode_sets: false,
            ignore_case: false,
            multiline: false,
            dot_all: false,
            named_groups: Vec::new(),
            literals: Vec::new(),
            classes: Vec::new(),
            unicode_properties: Vec::new(),
            matchers: Vec::new(),
            backref_names: Vec::new(),
            repeat_checks: Vec::new(),
            string_properties: Vec::new(),
            loops: Vec::new(),
            literal_alternatives: Vec::new(),
        }
    }

    #[inline(always)]
    pub fn literal_rest(&self, start: u32, len: u32) -> &[u16] {
        &self.literals[start as usize..start as usize + len as usize]
    }

    /// The code unit that `instruction` matches first, if it is a `Char` of the BMP or a `Literal` without case
    /// folding.
    #[inline(always)]
    pub fn leading_code_unit(&self, instruction: Option<&Instruction>) -> Option<u16> {
        match instruction? {
            Instruction::Char(code_point) => u16::try_from(*code_point).ok(),
            Instruction::Literal {
                first,
                ignore_case: false,
                ..
            } => Some(*first),
            _ => None,
        }
    }

    #[inline(always)]
    pub fn class(&self, index: u32) -> &CharRanges {
        &self.classes[index as usize]
    }

    #[inline(always)]
    pub fn unicode_property(&self, index: u32) -> &UnicodePropertyData {
        &self.unicode_properties[index as usize]
    }

    #[inline(always)]
    pub fn matcher(&self, index: u32) -> &SimpleMatch {
        &self.matchers[index as usize]
    }

    #[inline(always)]
    pub fn backref_name(&self, index: u32) -> &str {
        &self.backref_names[index as usize]
    }

    #[inline(always)]
    pub fn repeat_check(&self, index: u32) -> &RepeatCheck {
        &self.repeat_checks[index as usize]
    }

    #[inline(always)]
    pub fn string_property(&self, index: u32) -> &StringProperty {
        &self.string_properties[index as usize]
    }

    #[inline(always)]
    pub fn simple_loop(&self, index: u32) -> &SimpleLoop {
        &self.loops[index as usize]
    }

    /// Set `same_matcher_suffix_min` of the loop of each `GreedyLoop` instruction.
    ///
    /// The suffix of a loop is the run of `GreedyLoop` and `LazyLoop` instructions right after it
    /// that have the same matcher. One backward pass keeps the run that starts at `pc + 1`.
    pub fn compute_same_matcher_suffix_mins(&mut self) {
        // The loop at `pc + 1`, and the sum (None on overflow) and positive-min flag of the run
        // of loops with its matcher that starts there.
        let mut next_run: Option<(u32, Option<u32>, bool)> = None;

        for pc in (0..self.instructions.len()).rev() {
            let (Instruction::GreedyLoop { index, .. } | Instruction::LazyLoop(index)) = self.instructions[pc] else {
                next_run = None;
                continue;
            };
            let simple_loop = &self.loops[index as usize];

            let (suffix_total, suffix_has_positive_min) = match next_run {
                Some((next_index, total, has_positive_min))
                    if self.loops[next_index as usize].matcher == simple_loop.matcher =>
                {
                    (total, has_positive_min)
                }
                _ => (Some(0), false),
            };
            next_run = Some((
                index,
                suffix_total.and_then(|total| total.checked_add(simple_loop.min)),
                suffix_has_positive_min || simple_loop.min > 0,
            ));

            if let Instruction::GreedyLoop { .. } = self.instructions[pc] {
                let suffix_min = if suffix_has_positive_min { suffix_total } else { None };
                self.loops[index as usize].same_matcher_suffix_min = suffix_min;
                self.instructions[pc] = Instruction::GreedyLoop {
                    index,
                    same_matcher_suffix: suffix_min.is_some(),
                };
            }
        }
    }

    pub fn emit(&mut self, inst: Instruction) -> u32 {
        let idx = self.instructions.len() as u32;
        self.instructions.push(inst);
        idx
    }

    pub fn current_offset(&self) -> u32 {
        self.instructions.len() as u32
    }
}

/// Encode a Unicode code point as WTF-16 into `out`.
/// Returns `None` if the code point is out of range (> U+10FFFF).
pub fn append_code_point_wtf16(out: &mut Vec<u16>, cp: u32) -> Option<()> {
    if cp > 0x10FFFF {
        return None;
    }
    code_point_to_utf16(cp, |code_unit| out.push(code_unit));
    Some(())
}
