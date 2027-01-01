/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

use std::borrow::Cow;

use ak::character_types::is_ascii_space;
use ak::unicode_utils::{
    code_point_at, code_unit_length_for_code_point, is_utf16_low_surrogate, previous_code_point_at,
};

use libgfx_rust::font::{EmojiPresentation, FontHandle, FrozenFontList, emoji_presentation_for_code_point};

#[derive(Clone, Copy)]
#[repr(u8)]
enum LineBreakMode {
    Strict,
    Normal,
    Loose,
    LooseJapanese,
    LooseChinese,
    NormalJapaneseOrChinese,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineBreakLanguage {
    Other,
    Japanese,
    Chinese,
}

impl LineBreakLanguage {
    /// Whether the rules of a 'line-break' value depend on the language of the text.
    pub(crate) fn matters_for(line_break: u8) -> bool {
        matches!(line_break, line_break::NORMAL | line_break::LOOSE)
    }

    pub(crate) fn from_tag(tag: &[u16]) -> Self {
        let is_alpha = |subtag: &[u16]| {
            subtag
                .iter()
                .all(|&unit| u8::try_from(unit).is_ok_and(|unit| unit.is_ascii_alphabetic()))
        };
        let matches = |subtag: &[u16], expected: &[u8]| {
            subtag.len() == expected.len()
                && subtag
                    .iter()
                    .zip(expected)
                    .all(|(&unit, &expected)| (unit | 0x20) == u16::from(expected))
        };
        let mut subtags = tag.split(|&unit| unit == u16::from(b'-'));
        let primary = subtags.next().unwrap_or_default();
        if !(2..=8).contains(&primary.len()) || !is_alpha(primary) {
            return Self::Other;
        }
        let mut candidate = subtags.next();
        // BCP47 permits up to three extlang subtags, only after a two- or three-letter primary language.
        if primary.len() <= 3 {
            for _ in 0..3 {
                if !candidate.is_some_and(|subtag| subtag.len() == 3 && is_alpha(subtag)) {
                    break;
                }
                candidate = subtags.next();
            }
        }
        // https://drafts.csswg.org/css-text-4/#script-tagging
        // Only this position can name a script. Region, variant, extension and private-use subtags cannot override it.
        if let Some(script) = candidate.filter(|subtag| subtag.len() == 4 && is_alpha(subtag)) {
            if [b"hant", b"hans", b"hani", b"hanb", b"bopo"]
                .iter()
                .any(|name| matches(script, *name))
            {
                return Self::Chinese;
            }
            if [b"jpan", b"hrkt", b"hira", b"kana"]
                .iter()
                .any(|name| matches(script, *name))
            {
                return Self::Japanese;
            }
            return Self::Other;
        }
        if matches(primary, b"ja") {
            Self::Japanese
        } else if matches(primary, b"zh") {
            Self::Chinese
        } else {
            Self::Other
        }
    }
}

#[cfg(test)]
mod language_tests {
    use super::LineBreakLanguage::{self, Chinese, Japanese, Other};

    #[test]
    fn explicit_script_overrides_line_break_language() {
        for (tag, expected) in [
            ("ko-Hani", Chinese),
            ("ja-Latn", Other),
            ("zh-Latn", Other),
            ("ja-Hans", Chinese),
            ("zh-Hira", Japanese),
            ("en-Jpan", Japanese),
            ("en-Hant", Chinese),
            ("en-Hans", Chinese),
            ("en-Hani", Chinese),
            ("en-Hanb", Chinese),
            ("en-Bopo", Chinese),
            ("en-Hrkt", Japanese),
            ("en-Hira", Japanese),
            ("en-Kana", Japanese),
            ("ja-Hang", Other),
            ("ja-Kore", Other),
            ("zh-Jamo", Other),
            ("zh-Zzzz", Other),
            ("JA-hAnS", Chinese),
            ("zh-cmn-Jpan", Japanese),
            ("ja-abc-def-ghi-Hans", Chinese),
            ("yue-Hant", Chinese),
        ] {
            let units: Vec<_> = tag.encode_utf16().collect();
            assert!(LineBreakLanguage::from_tag(&units) == expected, "{tag}");
        }
    }

    #[test]
    fn only_the_script_position_changes_line_break_language() {
        for (tag, expected) in [
            ("ja", Japanese),
            ("ja-JP", Japanese),
            ("JA-jp", Japanese),
            ("zh", Chinese),
            ("zh-Hant-TW", Chinese),
            ("ja-x-Latn", Japanese),
            ("ja-u-ca-hans", Japanese),
            ("ja-JP-Latn", Japanese),
            ("ja-1996-Latn", Japanese),
            ("ja-fonipa-Latn", Japanese),
            ("en-x-Jpan", Other),
            ("en-u-ca-jpan", Other),
            ("abcd-xyz-Jpan", Other),
            ("x-Jpan", Other),
            ("jあ-Jpan", Other),
            ("japanesee-Jpan", Other),
            ("", Other),
        ] {
            let units: Vec<_> = tag.encode_utf16().collect();
            assert!(LineBreakLanguage::from_tag(&units) == expected, "{tag}");
        }
    }
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn unicode_layout_grapheme_segmenter_create(text: *const u16, length_in_code_units: usize) -> *mut c_void;
    fn unicode_layout_line_segmenter_create(
        text: *const u16,
        length_in_code_units: usize,
        mode: LineBreakMode,
    ) -> *mut c_void;
    fn unicode_layout_segmenter_next_boundary(handle: *mut c_void, index: usize, inclusive: bool) -> i64;
    fn unicode_layout_segmenter_destroy(handle: *mut c_void);
    fn unicode_layout_word_boundaries(
        text: *const u16,
        length: usize,
        offset: usize,
        start: *mut usize,
        end: *mut usize,
    );
    safe fn unicode_layout_line_break_class(code_point: u32) -> u8;
    fn unicode_layout_find_forced_line_break(text: *const u16, length: usize, preserve_line_feeds: bool) -> usize;
    safe fn unicode_layout_joining_type(code_point: u32) -> u8;
    safe fn unicode_layout_code_point_has_emoji_property(code_point: u32) -> bool;
    safe fn unicode_layout_vertical_orientation(code_point: u32) -> u8;
    safe fn unicode_layout_cjk_script_class(code_point: u32) -> u8;
    safe fn unicode_layout_autospace_class(code_point: u32) -> u8;
    safe fn unicode_layout_paired_bracket_key(code_point: u32) -> i32;
}

// https://drafts.csswg.org/css-text-4/#text-spacing-classes
// LibUnicode's autospace character classes, in declaration order, after the zero of all other characters.
mod autospace_class {
    pub(super) const IDEOGRAPH: u8 = 1;
    pub(super) const NON_IDEOGRAPHIC_LETTER: u8 = 2;
    pub(super) const NON_IDEOGRAPHIC_NUMERAL: u8 = 3;
    pub(super) const MARK: u8 = 4;
    pub(super) const ENCLOSING_MARK: u8 = 5;
}

/// The autospace class of the typographic character unit that ends `text`, looking past the marks that belong to its
/// base. None where `text` has nothing but marks.
pub(super) fn last_autospace_class(text: &[u16]) -> Option<u8> {
    let mut is_enclosed = false;
    let mut index = text.len();
    while index > 0 {
        match unicode_layout_autospace_class(previous_code_point_at(text, &mut index)) {
            autospace_class::MARK => {}
            autospace_class::ENCLOSING_MARK => is_enclosed = true,
            class => return Some(unit_autospace_class(class, is_enclosed)),
        }
    }
    None
}

/// The autospace class of the typographic character unit that starts `text`. None where it starts with a mark, which
/// continues the unit before it.
pub(super) fn first_autospace_class(text: &[u16]) -> Option<u8> {
    if text.is_empty() {
        return None;
    }
    let class = unicode_layout_autospace_class(code_point_at(text, 0));
    if class == autospace_class::MARK || class == autospace_class::ENCLOSING_MARK {
        return None;
    }
    let mut index = code_unit_length_for_code_point(code_point_at(text, 0));
    while index < text.len() {
        let code_point = code_point_at(text, index);
        match unicode_layout_autospace_class(code_point) {
            autospace_class::MARK => index += code_unit_length_for_code_point(code_point),
            autospace_class::ENCLOSING_MARK => return Some(unit_autospace_class(class, true)),
            _ => break,
        }
    }
    Some(class)
}

/// Whether the marks that start `text`, and so continue a unit before it, include an enclosing mark.
pub(super) fn leading_marks_enclose(text: &[u16]) -> bool {
    let mut index = 0;
    while index < text.len() {
        let code_point = code_point_at(text, index);
        match unicode_layout_autospace_class(code_point) {
            autospace_class::MARK => index += code_unit_length_for_code_point(code_point),
            autospace_class::ENCLOSING_MARK => return true,
            _ => return false,
        }
    }
    false
}

/// Whether `text` holds at most one base character, so the unit that starts it is also the one that ends it.
pub(super) fn has_at_most_one_base(text: &[u16]) -> bool {
    let mut bases = 0;
    let mut index = 0;
    while index < text.len() {
        let code_point = code_point_at(text, index);
        let class = unicode_layout_autospace_class(code_point);
        if class != autospace_class::MARK && class != autospace_class::ENCLOSING_MARK {
            bases += 1;
            if bases > 1 {
                return false;
            }
        }
        index += code_unit_length_for_code_point(code_point);
    }
    true
}

// https://drafts.csswg.org/css-text-4/#character-properties
// "Grapheme clusters formed with an Enclosing Mark (Me) of the Common script are considered to be Other Symbols (So) in
//  the Common script."
fn unit_autospace_class(base_class: u8, is_enclosed: bool) -> u8 {
    if is_enclosed { 0 } else { base_class }
}

/// Whether text-autospace inserts space between a unit of class `before` and one of class `after`.
// https://drafts.csswg.org/css-text-4/#text-autospace-property
pub(super) fn autospace_applies_between(before: u8, after: u8, flags: u8) -> bool {
    use crate::css::computed_value_types::text_autospace;
    use autospace_class::*;
    // "ideograph-alpha: Creates 1/8ic spacing between ideographs and non-ideographic letters."
    // "ideograph-numeric: Creates 1/8ic spacing between ideographs and non-ideographic numerals."
    let applies_beside_ideograph = |other| match other {
        NON_IDEOGRAPHIC_LETTER => flags & text_autospace::IDEOGRAPH_ALPHA != 0,
        NON_IDEOGRAPHIC_NUMERAL => flags & text_autospace::IDEOGRAPH_NUMERIC != 0,
        _ => false,
    };
    (before == IDEOGRAPH && applies_beside_ideograph(after)) || (after == IDEOGRAPH && applies_beside_ideograph(before))
}

/// Whether text-autospace can insert space before the code unit at `index` of `text`, which then has to start a
/// prepared item. Where only marks come before it in `text`, they continue a unit before the text, so the space depends
/// on what that is.
pub(super) fn autospace_may_apply_before(text: &[u16], index: usize, flags: u8) -> bool {
    if flags == 0 || index == 0 {
        return false;
    }
    let Some(after) = first_autospace_class(&text[index..]).map(|class| autospace_class_in(class, flags)) else {
        return false;
    };
    match last_autospace_class(&text[..index]) {
        Some(before) => autospace_applies_between(autospace_class_in(before, flags), after, flags),
        None => after != 0,
    }
}

// LibUnicode's CJKScriptClass, in declaration order.
mod cjk_script_class {
    pub(super) const OTHER: u8 = 0;
    pub(super) const CJK: u8 = 1;
    pub(super) const NEUTRAL: u8 = 2;
}

/// Which code units of `text` are in a run of CJK script.
pub(crate) fn cjk_script_runs(text: &[u16]) -> Vec<bool> {
    let mut characters = Vec::with_capacity(text.len());
    let mut lengths = Vec::with_capacity(text.len());
    for character in char::decode_utf16(text.iter().copied()) {
        let (class, bracket, length) = match character {
            Ok(character) => {
                let class = unicode_layout_cjk_script_class(u32::from(character));
                let bracket = if class == cjk_script_class::NEUTRAL {
                    unicode_layout_paired_bracket_key(u32::from(character))
                } else {
                    0
                };
                (class, bracket, character.len_utf16())
            }
            Err(_) => (cjk_script_class::OTHER, 0, 1),
        };
        characters.push((class, bracket));
        lengths.push(length);
    }
    let runs = resolve_cjk_script_runs(&characters);
    runs.iter()
        .zip(lengths)
        .flat_map(|(&in_run, length)| std::iter::repeat_n(in_run, length))
        .collect()
}

// https://drafts.csswg.org/css-text-decor-4/#text-decoration-skip-ink-property
// [...] the UA should resolve the text into script runs as described in the "Implementation Notes" of [UAX24]
// "Unicode Script Property", in particular subsections 5.1 and 5.2.
// NB: A character of the Common or Inherited script takes the script of the character before it, or, at the start of
//     the text, of the first character after it that has a script of its own. But a closing bracket takes the script of
//     the opening bracket it pairs with, as does the text after it. Each character is a class and its paired-bracket key.
fn resolve_cjk_script_runs(characters: &[(u8, i32)]) -> Vec<bool> {
    // https://www.unicode.org/reports/tr24/#Common
    // [...] a stack depth of 63 is sufficient for most purposes.
    const OPEN_BRACKET_LIMIT: usize = 63;
    let mut runs = Vec::with_capacity(characters.len());
    let mut current = characters
        .iter()
        .find(|(class, _)| *class != cjk_script_class::NEUTRAL)
        .is_some_and(|(class, _)| *class == cjk_script_class::CJK);
    let mut open_brackets: Vec<(i32, bool)> = Vec::new();
    for &(class, bracket) in characters {
        if class != cjk_script_class::NEUTRAL {
            current = class == cjk_script_class::CJK;
        } else if bracket > 0 {
            if open_brackets.len() == OPEN_BRACKET_LIMIT {
                open_brackets.remove(0);
            }
            open_brackets.push((bracket, current));
        } else if bracket < 0
            && let Some(index) = open_brackets.iter().rposition(|(opening, _)| *opening == -bracket)
        {
            current = open_brackets[index].1;
            open_brackets.truncate(index);
        }
        runs.push(current);
    }
    runs
}

// LibUnicode's LineBreakClass, in declaration order.
mod line_break_class {
    pub(super) const ALPHABETIC: u8 = 0;
    pub(super) const NUMERIC: u8 = 1;
    pub(super) const IDEOGRAPHIC: u8 = 2;
    pub(super) const AMBIGUOUS: u8 = 3;
    pub(super) const COMPLEX_CONTEXT: u8 = 4;
    pub(super) const COMBINING_MARK: u8 = 5;
    pub(super) const CONDITIONAL_JAPANESE_STARTER: u8 = 6;
    pub(super) const HANGUL_JAMO: u8 = 7;
    pub(super) const OPEN_PUNCTUATION: u8 = 8;
    pub(super) const CLOSE_PUNCTUATION: u8 = 9;
    pub(super) const BREAK_SYMBOLS: u8 = 10;
    pub(super) const INFIX_NUMERIC_SEPARATOR: u8 = 11;
    pub(super) const PREFIX_NUMERIC: u8 = 12;
    pub(super) const POSTFIX_NUMERIC: u8 = 13;
    pub(super) const HYPHEN: u8 = 14;
    pub(super) const GLUE: u8 = 15;
    pub(super) const WORD_JOINER: u8 = 16;
    pub(super) const ZERO_WIDTH_JOINER: u8 = 17;
    pub(super) const OTHER: u8 = 18;
}

fn line_break_class(code_point: u32) -> u8 {
    unicode_layout_line_break_class(code_point)
}

pub(super) fn next_forced_line_break(text: &[u16], preserve_line_feeds: bool) -> usize {
    // SAFETY: LibUnicode reads the supplied UTF-16 slice synchronously.
    unsafe { unicode_layout_find_forced_line_break(text.as_ptr(), text.len(), preserve_line_feeds) }
}

pub(crate) const SOFT_HYPHEN: u16 = 0xad;

/// Whether a line that breaks right after `text[..end]` breaks at a soft hyphen there, and so ends in a hyphen: The
/// text has to end in a soft hyphen that no whitespace follows, since the line breaks at that whitespace instead.
pub(crate) fn breaks_at_soft_hyphen(text: &[u16], end: usize) -> bool {
    end > 0
        && text[end - 1] == SOFT_HYPHEN
        && text
            .get(end)
            .is_none_or(|&code_unit| !(code_unit < 0x80 && is_ascii_space(code_unit)))
}

// LibUnicode's JoiningType, in declaration order.
mod joining_type {
    pub(super) const NON_JOINING: u8 = 0;
    pub(super) const TRANSPARENT: u8 = 1;
    pub(super) const DUAL_JOINING: u8 = 2;
    pub(super) const JOIN_CAUSING: u8 = 3;
    pub(super) const LEFT_JOINING: u8 = 4;
    pub(super) const RIGHT_JOINING: u8 = 5;
}

fn joining_type(code_point: u32) -> u8 {
    // OPTIMIZATION: Below U+0300, only U+00AD SOFT HYPHEN takes part in joining, as a transparent character.
    if code_point < 0x300 && code_point != 0xad {
        return joining_type::NON_JOINING;
    }
    unicode_layout_joining_type(code_point)
}

/// The joining type of the first character in `text[start..end]` that is not transparent to joining, such as most marks
/// are, which shaping looks past for the letter that a letter joins.
fn first_joining_type_in(text: &[u16], start: usize, end: usize) -> u8 {
    let mut index = start;
    while index < end {
        let code_point = code_point_at(text, index);
        let joining_type = joining_type(code_point);
        if joining_type != joining_type::TRANSPARENT {
            return joining_type;
        }
        index += code_unit_length_for_code_point(code_point);
    }
    joining_type::NON_JOINING
}

/// Like `first_joining_type_in()`, for the last such character.
fn last_joining_type_in(text: &[u16], start: usize, end: usize) -> u8 {
    let mut index = end;
    while index > start {
        let joining_type = joining_type(previous_code_point_at(text, &mut index));
        if joining_type != joining_type::TRANSPARENT {
            return joining_type;
        }
    }
    joining_type::NON_JOINING
}

/// Whether the letters at the edges of `range` join the letters of `text` around it, so that shaping the range on its
/// own gives them the forms they take in the whole text.
pub(crate) fn joining_context(text: &[u16], range: std::ops::Range<usize>) -> libgfx_rust::text_layout::JoiningContext {
    use joining_type::*;
    if range.is_empty() {
        return Default::default();
    }
    // A space blocks joining even when the word starts or ends with transparent marks.
    let starts_after_space = range.start == 0 || text[range.start - 1] == 0x20;
    let ends_before_space = range.end == text.len() || text[range.end] == 0x20;
    if starts_after_space && ends_before_space {
        return Default::default();
    }
    let joins_following = |joining_type| matches!(joining_type, DUAL_JOINING | JOIN_CAUSING | LEFT_JOINING);
    let joins_preceding = |joining_type| matches!(joining_type, DUAL_JOINING | JOIN_CAUSING | RIGHT_JOINING);
    libgfx_rust::text_layout::JoiningContext {
        joins_before: joins_preceding(first_joining_type_in(text, range.start, range.end))
            && joins_following(last_joining_type_in(text, 0, range.start)),
        joins_after: joins_following(last_joining_type_in(text, range.start, range.end))
            && joins_preceding(first_joining_type_in(text, range.end, text.len())),
    }
}

// Stand-ins for the Unicode library's segmenters and the host's code point facts, which a unit test links through a
// document's render state but never reaches.
#[cfg(test)]
mod unicode_test_stubs {
    use std::ffi::c_void;

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_find_forced_line_break(
        text: *const u16,
        length: usize,
        preserve_line_feeds: bool,
    ) -> usize {
        // SAFETY: The caller supplies the UTF-16 slice for the duration of this call.
        let text = unsafe { std::slice::from_raw_parts(text, length) };
        text.iter()
            .position(|&unit| {
                matches!(unit, 0x0b | 0x0c | 0x85 | 0x2028 | 0x2029) || (preserve_line_feeds && unit == 0x0a)
            })
            .unwrap_or(length)
    }
    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_grapheme_segmenter_create(
        _text: *const u16,
        _length_in_code_units: usize,
    ) -> *mut c_void {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_line_segmenter_create(
        _text: *const u16,
        _length_in_code_units: usize,
        _mode: super::LineBreakMode,
    ) -> *mut c_void {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_segmenter_next_boundary(_handle: *mut c_void, _index: usize, _inclusive: bool) -> i64 {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_word_boundaries(
        _text: *const u16,
        _length: usize,
        _offset: usize,
        _start: *mut usize,
        _end: *mut usize,
    ) {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_general_category(code_point: u32) -> u8 {
        let code_point = u8::try_from(code_point).expect("unit tests only match ASCII first-letter text");
        assert!(code_point.is_ascii_alphanumeric() || code_point.is_ascii_whitespace());
        // NB: The values of ICU's UCharCategory for letters, digits and spaces.
        if code_point.is_ascii_alphabetic() {
            1
        } else if code_point.is_ascii_digit() {
            9
        } else if code_point == b' ' {
            12
        } else {
            0
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_line_break_class(_code_point: u32) -> u8 {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_joining_type(_code_point: u32) -> u8 {
        unreachable!("no unit test shapes text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_code_point_has_emoji_property(_code_point: u32) -> bool {
        unreachable!("no unit test segments text");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_vertical_orientation(_code_point: u32) -> u8 {
        unreachable!("no unit test sets text vertically");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_cjk_script_class(_code_point: u32) -> u8 {
        unreachable!("no unit test classifies scripts");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_autospace_class(_code_point: u32) -> u8 {
        unreachable!("no unit test spaces text automatically");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_layout_paired_bracket_key(_code_point: u32) -> i32 {
        unreachable!("no unit test pairs brackets");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SoftWraps {
    None,
    After,
    /// ASCII letters and digits that would otherwise each form their own chunk.
    AfterEach,
}

/// A run of the code units of a text that is shaped as one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextChunk {
    pub start: u32,
    pub length: u32,
    /// Which of the fonts of its [`ChunkedText`] the chunk is set in.
    pub font_index: u16,
    pub has_breaking_newline: bool,
    pub has_breaking_tab: bool,
    pub is_all_whitespace: bool,
    pub(super) wraps: SoftWraps,
    pub grapheme_continuation: GraphemeContinuation,
    pub bidi_level: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GraphemeContinuation {
    None,
    StartsInside,
    EntireChunk,
}

/// Everything about the style that affects segmentation and whether adjacent chunks can be shaped independently.
#[derive(Clone, PartialEq)]
pub(super) struct TextChunkStyle {
    pub frozen_font_list: libgfx_rust::font::FrozenFontListRef,
    /// Loading a face can change the choice of font without replacing the cascade.
    pub frozen_font_list_fill_generation: u32,
    pub shaping_language: libgfx_rust::text_layout::ShapingLanguage,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub white_space_collapse: u8,
    pub word_break: u8,
    pub line_break: u8,
    pub line_break_language: LineBreakLanguage,
    /// The language whose case mapping the small capitals of the text follow.
    pub case_language: libgfx_rust::font::CaseLanguage,
    /// Whether a soft hyphen (U+00AD) gives a soft wrap opportunity after it, which it does unless hyphens is none.
    pub breaks_after_soft_hyphen: bool,
    pub font_variant_emoji: u8,
    pub should_wrap_lines: bool,
    pub should_respect_linebreaks: bool,
    /// Whether the text is vertical text in mixed orientation, where some characters are typeset upright and others
    /// sideways.
    pub splits_at_orientation_changes: bool,
    /// The text-autospace flags that apply to the text. Each place they insert space starts a chunk.
    pub autospace: u8,
}

const _: () = assert!(size_of::<TextChunk>() == 16);

impl TextChunk {
    /// The font index of a chunk made outside any chunked text, whose font its maker keeps beside it.
    pub(crate) const FONT_INDEX_OUTSIDE_ANY_CHUNKED_TEXT: u16 = u16::MAX;

    /// The code unit of the text the chunk starts at.
    #[inline]
    pub(crate) fn start(&self) -> usize {
        self.start as usize
    }

    /// How many code units the chunk has.
    #[inline]
    pub(crate) fn length(&self) -> usize {
        self.length as usize
    }

    /// What a chunk stores of an offset into its text, or of a count of its code units.
    #[inline]
    pub(crate) fn code_units(count: usize) -> u32 {
        u32::try_from(count).expect("a text has fewer than 2^32 code units")
    }
}

/// Where `font` is among the fonts of the text, adding it on first use.
pub(super) fn index_of_font(fonts: &mut smallvec::SmallVec<[FontHandle; 1]>, font: Cow<'_, FontHandle>) -> u16 {
    let index = match fonts.iter().rposition(|kept| *kept == *font) {
        Some(index) => index,
        None => {
            fonts.push(font.into_owned());
            fonts.len() - 1
        }
    };
    u16::try_from(index).expect("a text is set in fewer than 65536 fonts")
}

/// Scratch space for one text node at a time. Only the prepared items survive paragraph preparation.
#[derive(Default)]
pub(super) struct ChunkedText {
    chunks: smallvec::SmallVec<[TextChunk; 8]>,
    fonts: smallvec::SmallVec<[FontHandle; 1]>,
}

impl ChunkedText {
    pub(super) fn collect(&mut self, text: &[u16], style: &TextChunkStyle, bidi_levels: Option<&[u8]>) {
        self.chunks.clear();
        self.fonts.clear();
        TextChunker::new(text, style, bidi_levels, &mut self.fonts).collect_chunks(&mut self.chunks);
    }

    pub(crate) fn font_of(&self, chunk: &TextChunk) -> &FontHandle {
        &self.fonts[usize::from(chunk.font_index)]
    }
}

impl std::ops::Deref for ChunkedText {
    type Target = [TextChunk];

    fn deref(&self) -> &Self::Target {
        &self.chunks
    }
}

pub(super) fn word_boundaries(text: &[u16], offset: usize) -> std::ops::Range<usize> {
    let mut start = 0;
    let mut end = text.len();
    // SAFETY: The Unicode service borrows the buffer only for this call and
    // writes its boundaries into the two live output slots.
    unsafe { unicode_layout_word_boundaries(text.as_ptr(), text.len(), offset, &raw mut start, &raw mut end) };
    start..end
}

pub(crate) struct IcuSegmenterHandle {
    raw: *mut c_void,
}

// SAFETY: The handle owns its segmenter, which shares nothing with another, so the thread that holds the handle may
// change.
unsafe impl Send for IcuSegmenterHandle {}

impl IcuSegmenterHandle {
    fn next_boundary(&self, index: usize, inclusive: bool) -> Option<usize> {
        // SAFETY: The handle is live until drop, and the text it references
        // outlives it per the segmenter constructor contracts below.
        let boundary = unsafe { unicode_layout_segmenter_next_boundary(self.raw, index, inclusive) };
        (boundary >= 0).then_some(boundary as usize)
    }
}

impl Drop for IcuSegmenterHandle {
    fn drop(&mut self) {
        // SAFETY: The handle was created by a unicode_layout_*_segmenter_create
        // call and is destroyed exactly once.
        unsafe { unicode_layout_segmenter_destroy(self.raw) };
    }
}

pub(crate) enum GraphemeSegmenter {
    SingleCodeUnits {
        length_in_code_units: usize,
    },
    /// Every code unit is its own grapheme cluster except in a CR LF pair.
    SimpleWithCarriageReturns {
        length_in_code_units: usize,
        /// Where each LF that follows a CR is, in increasing order.
        line_feeds_after_carriage_returns: Box<[usize]>,
    },
    Icu {
        handle: IcuSegmenterHandle,
        length_in_code_units: usize,
        /// One bit per code unit: whether it is a code point below U+0300 other than CR.
        latin_code_units: Box<[u64]>,
    },
}

// No code point below U+0300 extends or joins a grapheme cluster, and only CR joins the code point after it (CR LF).
fn is_latin_code_unit_outside_clusters(code_unit: u16) -> bool {
    code_unit < 0x300 && code_unit != 0x0d
}

// These code units have a boundary between them except for CR LF.
// Leave out the join controls in General Punctuation and the combining marks for symbols.
// https://unicode.org/reports/tr29/#Grapheme_Cluster_Boundary_Rules
fn is_simple_grapheme_unit(unit: u16) -> bool {
    unit < 0x300 || matches!(unit, 0x2000..=0x200b | 0x200e..=0x20cf | 0x2100..=0x2bff)
}

impl GraphemeSegmenter {
    pub(crate) fn new(text: &[u16]) -> Self {
        let first_cluster_candidate = text
            .iter()
            .take_while(|&&unit| is_latin_code_unit_outside_clusters(unit))
            .count();
        if first_cluster_candidate == text.len() {
            return Self::SingleCodeUnits {
                length_in_code_units: text.len(),
            };
        };
        let remaining = &text[first_cluster_candidate..];
        if remaining.iter().copied().all(is_simple_grapheme_unit) {
            if !remaining.contains(&0x0d) {
                return Self::SingleCodeUnits {
                    length_in_code_units: text.len(),
                };
            }
            let line_feeds_after_carriage_returns = text
                .windows(2)
                .enumerate()
                .filter(|(_, pair)| *pair == [0x0d, 0x0a])
                .map(|(index, _)| index + 1)
                .collect();
            return Self::SimpleWithCarriageReturns {
                length_in_code_units: text.len(),
                line_feeds_after_carriage_returns,
            };
        }
        let mut latin_code_units = vec![0u64; text.len().div_ceil(64)].into_boxed_slice();
        for (chunk, bits) in text.chunks(64).zip(&mut latin_code_units) {
            let mut word = 0u64;
            for (shift, &unit) in chunk.iter().enumerate() {
                word |= u64::from(is_latin_code_unit_outside_clusters(unit)) << shift;
            }
            *bits = word;
        }
        // SAFETY: The chunker borrows the text for its whole lifetime and the
        // segmenter handle is dropped with the chunker, so the ICU segmenter
        // never outlives the buffer it references.
        let raw = unsafe { unicode_layout_grapheme_segmenter_create(text.as_ptr(), text.len()) };
        Self::Icu {
            handle: IcuSegmenterHandle { raw },
            length_in_code_units: text.len(),
            latin_code_units,
        }
    }

    pub(crate) fn next_boundary(&self, index: usize, inclusive: bool) -> Option<usize> {
        match self {
            Self::SingleCodeUnits { length_in_code_units } => {
                if inclusive && index <= *length_in_code_units {
                    return Some(index);
                }
                if index >= *length_in_code_units {
                    return None;
                }
                Some(index + 1)
            }
            Self::SimpleWithCarriageReturns {
                length_in_code_units,
                line_feeds_after_carriage_returns,
            } => {
                let is_boundary = |index: usize| line_feeds_after_carriage_returns.binary_search(&index).is_err();
                if inclusive && index <= *length_in_code_units && is_boundary(index) {
                    return Some(index);
                }
                if index >= *length_in_code_units {
                    return None;
                }
                (index + 1..=*length_in_code_units).find(|&boundary| is_boundary(boundary))
            }
            Self::Icu {
                handle,
                length_in_code_units,
                latin_code_units,
            } => {
                // OPTIMIZATION: Two code points below U+0300 have a grapheme cluster boundary between them, unless the
                //               first one is CR. So do such a code point and the end of the text.
                let is_latin = |index: usize| latin_code_units[index / 64] & (1 << (index % 64)) != 0;
                let length = *length_in_code_units;
                let boundary = if inclusive {
                    (index > 0 && index < length && is_latin(index - 1) && is_latin(index)).then_some(index)
                } else {
                    (index < length && is_latin(index) && (index + 1 == length || is_latin(index + 1)))
                        .then_some(index + 1)
                };
                if boundary.is_some() {
                    debug_assert_eq!(boundary, handle.next_boundary(index, inclusive));
                    return boundary;
                }
                handle.next_boundary(index, inclusive)
            }
        }
    }
}

struct LineSegmenter<'text> {
    text: &'text [u16],
    mode: LineBreakMode,
    text_is_broken_with_ascii_rules: std::cell::OnceCell<bool>,
    handle: std::cell::OnceCell<IcuSegmenterHandle>,
    /// An interval of offsets whose first boundary is the end of the interval.
    last_search: std::cell::Cell<Option<(usize, usize)>>,
}

impl<'text> LineSegmenter<'text> {
    fn new(text: &'text [u16], line_break: u8, language: LineBreakLanguage) -> Self {
        let mode = match (line_break, language) {
            (line_break::LOOSE, LineBreakLanguage::Japanese) => LineBreakMode::LooseJapanese,
            (line_break::LOOSE, LineBreakLanguage::Chinese) => LineBreakMode::LooseChinese,
            (line_break::LOOSE, LineBreakLanguage::Other) => LineBreakMode::Loose,
            (line_break::NORMAL, LineBreakLanguage::Other) => LineBreakMode::Normal,
            (line_break::NORMAL, _) => LineBreakMode::NormalJapaneseOrChinese,
            _ => LineBreakMode::Strict,
        };
        Self {
            text,
            mode,
            text_is_broken_with_ascii_rules: std::cell::OnceCell::new(),
            handle: std::cell::OnceCell::new(),
            last_search: std::cell::Cell::new(None),
        }
    }

    fn handle(&self) -> &IcuSegmenterHandle {
        self.handle.get_or_init(|| {
            // SAFETY: See GraphemeSegmenter::new; the same lifetime contract holds,
            // and the C++ side picks the ASCII line-breaking fast path internally.
            let raw = unsafe { unicode_layout_line_segmenter_create(self.text.as_ptr(), self.text.len(), self.mode) };
            IcuSegmenterHandle { raw }
        })
    }

    fn is_boundary(&self, index: usize) -> bool {
        let text_is_broken_with_ascii_rules = *self.text_is_broken_with_ascii_rules.get_or_init(|| {
            self.text
                .iter()
                .all(|&code_unit| matches!(code_unit, 0x09..=0x0d | 0x20..=0x7e))
        });
        if text_is_broken_with_ascii_rules
            && let Some(is_boundary) = ascii_line_break_at_whitespace_or_text_edge(self.text, index)
        {
            debug_assert_eq!(is_boundary, self.handle().next_boundary(index, true) == Some(index));
            return is_boundary;
        }
        // OPTIMIZATION: Asking ICU for one break makes it read all the text up to there.
        // NB: The rules for Japanese and Chinese break around curly quotes.
        if !matches!(
            self.mode,
            LineBreakMode::NormalJapaneseOrChinese | LineBreakMode::LooseJapanese | LineBreakMode::LooseChinese
        ) && let Some(is_boundary) = latin_line_break_at(self.text, index)
        {
            debug_assert_eq!(is_boundary, self.handle().next_boundary(index, true) == Some(index));
            return is_boundary;
        }
        // The chunker visits the text in order. Walk the breaks in order too, even
        // when an ASCII fast path answers some of the queries in between. Asking ICU
        // to seek to each new offset can make it rescan the start of the paragraph.
        if let Some((start, mut boundary)) = self.last_search.get()
            && index >= start
        {
            while boundary < index {
                let Some(next) = self.handle().next_boundary(boundary, false) else {
                    return false;
                };
                self.last_search.set(Some((boundary + 1, next)));
                boundary = next;
            }
            return boundary == index;
        }

        // A search that starts inside a surrogate pair can find a boundary before
        // the requested offset. Such a result doesn't give us an interval to reuse.
        let boundary = self.handle().next_boundary(index, true);
        if let Some(end) = boundary
            && end >= index
        {
            self.last_search.set(Some((index, end)));
        }
        boundary == Some(index)
    }
}

/// Whether a code point is typeset upright in vertical text whose text orientation is 'mixed'.
// https://drafts.csswg.org/css-writing-modes-4/#vertical-orientations
// "When text-orientation is mixed, the UA must determine the orientation of each typographic character unit by its
//  Vertical_Orientation property: typesetting it upright if its orientation property is U, Tu, or Tr; or typesetting
//  it sideways (90° clockwise from horizontal) if its orientation property is R."
pub(crate) fn code_point_is_upright_in_mixed_orientation(code_point: u32) -> bool {
    // LibUnicode's VerticalOrientation, in declaration order: Rotated comes first.
    const ROTATED: u8 = 0;
    unicode_layout_vertical_orientation(code_point) != ROTATED
}

const ASCII_ALPHANUMERIC: u128 = {
    const LETTERS: u128 = (1 << 26) - 1;
    const DIGITS: u128 = (1 << 10) - 1;
    (LETTERS << b'a') | (LETTERS << b'A') | (DIGITS << b'0')
};

// Keep the font and boundary checks off the path for ASCII words.
#[inline(never)]
fn can_skip_latin_letter(text: &[u16], index: usize, uses_first_font: &impl Fn(usize, u16) -> bool) -> bool {
    // Latin letters and a medial apostrophe have no line break or grapheme continuation within the word.
    (index == 0 || inside_latin_word(text, index))
        && (inside_latin_word(text, index + 1) || (index > 0 && matches!(text.get(index + 1), None | Some(0x20))))
        && uses_first_font(index, text[index])
}

/// Skip letters and digits that use the first font and cannot join a grapheme
/// with the next character. Leave the last character to the chunker whenever
/// the following non-ASCII character may affect it.
#[inline]
fn word_prefix_to_skip(text: &[u16], word_characters: u128, uses_first_font: impl Fn(usize, u16) -> bool) -> usize {
    for (index, &unit) in text.iter().enumerate() {
        if unit >= 128 {
            if word_characters != 0 && can_skip_latin_letter(text, index, &uses_first_font) {
                continue;
            }
            return index.saturating_sub(1);
        }
        // Select the word before testing the bit, so a letter needs only a single-word shift.
        let word = if unit < 64 {
            word_characters as u64
        } else {
            (word_characters >> 64) as u64
        };
        if word & (1 << (unit % 64)) == 0 {
            // A word often ends with punctuation and a space. Keep scanning words
            // in the first font if the ASCII line breaker keeps the mark with it.
            if text.get(index + 1) == Some(&0x20)
                && (unit as u8).is_ascii_punctuation()
                && ascii_line_break_at(text, index) == Some(false)
                && uses_first_font(index, unit)
            {
                return index + 1;
            }
            return index;
        }
    }
    text.len()
}

fn is_interword_space(code_point: u32) -> bool {
    code_point == 0x0020 || code_point == 0x00a0
}

fn is_latin_letter(unit: u16) -> bool {
    matches!(unit, 0x41..=0x5a | 0x61..=0x7a | 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x17f)
}

// https://unicode.org/reports/tr14/#LB28
// Latin letters (AL) stay together. LB19 and LB19a also keep an apostrophe
// (U+2019, QU) between two such letters with the word on both sides.
fn inside_latin_word(text: &[u16], index: usize) -> bool {
    let Some((before, after)) = text.split_at_checked(index) else {
        return false;
    };
    match (before, after) {
        ([.., a, 0x2019], [b, ..]) | ([.., a], [0x2019, b, ..] | [b, ..]) => is_latin_letter(*a) && is_latin_letter(*b),
        _ => false,
    }
}

// INTEROP: Use browser-compatible line-breaking rules for printable ASCII. Unicode line breaking alone permits
//          additional breaks within punctuation sequences, which also prevents contextual shaping when those
//          sequences are split into separate chunks.
fn ascii_line_break_at(text: &[u16], index: usize) -> Option<bool> {
    if index == 0 || index >= text.len() {
        return None;
    }
    let before = text[index - 1];
    let after = text[index];
    if !(0x21..=0x7f).contains(&before) || !(0x21..=0x7f).contains(&after) {
        return None;
    }

    let before = before as u8;
    let after = after as u8;
    if before == b'-' && after.is_ascii_digit() {
        return Some(index > 1 && text[index - 2] <= 0x7f && (text[index - 2] as u8).is_ascii_alphanumeric());
    }
    if before.is_ascii_alphanumeric()
        || matches!(
            before,
            b'$' | b'\'' | b'(' | b'/' | b'<' | b'@' | b'[' | b'^'..=b'`' | b'{' | 0x7f
        )
        || matches!(
            after,
            b'!' | b')' | b',' | b'.' | b'/' | b':' | b';' | b'?' | b']' | b'}'
        )
        || (before == b'?' && matches!(after, b'"' | b'\''))
        || (before == b'-' && after == b'$')
    {
        return Some(false);
    }
    Some(matches!(after, b'(' | b'<' | b'[' | b'{') || matches!(before, b'-' | b'?'))
}

/// Whether the line breaks between two characters of ordinary Latin text, such as accented words, curly quotes and em
/// dashes, where these characters alone tell. None where they don't, such as next to a space.
// https://unicode.org/reports/tr14/#Algorithm
fn latin_line_break_at(text: &[u16], index: usize) -> Option<bool> {
    #[derive(PartialEq)]
    enum Class {
        Word,
        Quote,
        Closing,
        Hyphen,
        EmDash,
    }
    let class_of = |unit: u16| match unit {
        0x30..=0x39 => Some(Class::Word),
        _ if is_latin_letter(unit) => Some(Class::Word),
        0xab | 0xbb | 0x2018 | 0x2019 | 0x201c | 0x201d => Some(Class::Quote),
        0x21 | 0x29 | 0x2c | 0x2e | 0x2f | 0x3a | 0x3b | 0x3f | 0x5d | 0x7d => Some(Class::Closing),
        0x2d => Some(Class::Hyphen),
        0x2014 => Some(Class::EmDash),
        _ => None,
    };
    let before = class_of(*text.get(index.checked_sub(1)?)?)?;
    let after = class_of(*text.get(index)?)?;
    match (before, after) {
        // LB20a: A hyphen that starts a word stays with it, so only one after a letter is known to end one.
        (Class::Hyphen, Class::Word) => {
            (index >= 2 && is_latin_letter(text[index - 2]) && is_latin_letter(text[index])).then_some(true)
        }
        (Class::Hyphen, _) => None,
        // LB13, LB15d and LB21: × CL, × CP, × EX, × SY, × IS, × HY
        (_, Class::Closing | Class::Hyphen) => Some(false),
        // LB19 and LB19a: × QU, QU ×
        (Class::Quote, _) | (_, Class::Quote) => Some(false),
        // LB23, LB25 and LB28: (AL | NU) × (AL | NU)
        (Class::Word, Class::Word) => Some(false),
        // LB17 and LB31: B2 × B2, ÷ B2, B2 ÷
        (before, after) if before == Class::EmDash || after == Class::EmDash => Some(before != after),
        _ => None,
    }
}

/// Mirrors LibUnicode's compute_ascii_line_boundaries() at the edges of a text of printable ASCII and ASCII whitespace,
/// and next to its whitespace.
fn ascii_line_break_at_whitespace_or_text_edge(text: &[u16], index: usize) -> Option<bool> {
    if index == 0 || index == text.len() {
        return Some(true);
    }
    let (Some(&before), Some(&after)) = (text.get(index - 1), text.get(index)) else {
        return None;
    };
    let (Ok(before), Ok(after)) = (u8::try_from(before), u8::try_from(after)) else {
        return None;
    };
    if !is_ascii_space(before) && !is_ascii_space(after) {
        return None;
    }

    let is_mandatory_break = |code_unit: u8| matches!(code_unit, b'\n'..=b'\r');
    if before == b'\r' && after == b'\n' {
        return Some(false);
    }
    if is_mandatory_break(before) {
        return Some(true);
    }
    if is_mandatory_break(after) || after == b' ' {
        return Some(false);
    }
    let last_non_space_before = text[..index]
        .iter()
        .rev()
        .find(|&&code_unit| code_unit != u16::from(b' '));
    if last_non_space_before.is_some_and(|&code_unit| matches!(u8::try_from(code_unit), Ok(b'(' | b'[' | b'{'))) {
        return Some(false);
    }
    if matches!(after, b')' | b']' | b'}' | b'!' | b'?' | b'/') {
        return Some(false);
    }
    if matches!(after, b',' | b'.' | b':' | b';') {
        let followed_by_digit = text
            .get(index + 1)
            .is_some_and(|&code_unit| matches!(u8::try_from(code_unit), Ok(b'0'..=b'9')));
        return Some(before == b' ' && followed_by_digit);
    }
    if before == b' ' {
        return Some(true);
    }
    Some(!matches!(before, b'"' | b'\'') && !matches!(after, b'"' | b'\'' | b'\t' | b'|' | b'-'))
}

// A chunk while it is still being accumulated: where it starts, plus the properties shared by
// every chunk that can be committed from it.
#[derive(Clone, Copy)]
struct PendingChunk {
    start: usize,
    font_index: u16,
    bidi_level: u8,
    is_upright: bool,
    broken_on_tab: bool,
    grapheme_end_at_start: usize,
}

impl PendingChunk {
    #[inline]
    fn finish(&self, end: usize, break_flags: ChunkBreakFlags, font_index: u16, is_all_whitespace: bool) -> TextChunk {
        let start = self.start;
        debug_assert!(start < end);
        let length_in_code_units = end - start;
        let grapheme_continuation = if start >= self.grapheme_end_at_start {
            GraphemeContinuation::None
        } else if end <= self.grapheme_end_at_start {
            GraphemeContinuation::EntireChunk
        } else {
            GraphemeContinuation::StartsInside
        };
        TextChunk {
            start: TextChunk::code_units(start),
            length: TextChunk::code_units(length_in_code_units),
            font_index,
            has_breaking_newline: break_flags.has_breaking_newline,
            has_breaking_tab: break_flags.has_breaking_tab,
            is_all_whitespace,
            wraps: if break_flags.can_break_after {
                SoftWraps::After
            } else {
                SoftWraps::None
            },
            grapheme_continuation,
            bidi_level: self.bidi_level,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ChunkBreakFlags {
    has_breaking_newline: bool,
    has_breaking_tab: bool,
    can_break_after: bool,
}

fn is_regional_indicator(code_point: u32) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&code_point)
}

/// The number of regional indicators at the end of a text.
pub(crate) fn trailing_regional_indicator_count(text: &[u16]) -> usize {
    let mut index = text.len();
    let mut count = 0;
    while index > 0 && is_regional_indicator(previous_code_point_at(text, &mut index)) {
        count += 1;
    }
    count
}

/// Whether there is a soft wrap opportunity between the end of `before` and the start of `after`, such as the texts
/// of two text nodes that follow each other on a line. `code_unit_before` is the last code unit of the text before
/// `before`, if any. `regional_indicators_before` is the number of regional indicators that end `before`, including
/// any in text before it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn soft_wrap_opportunity_between(
    before: &[u16],
    after: &[u16],
    code_unit_before: Option<u16>,
    regional_indicators_before: usize,
    word_break: u8,
    line_break: u8,
    line_break_language: LineBreakLanguage,
    breaks_after_soft_hyphen: bool,
) -> bool {
    let (Some(&last), Some(&first)) = (before.last(), after.first()) else {
        return false;
    };
    if last == SOFT_HYPHEN && !breaks_after_soft_hyphen && line_break != line_break::ANYWHERE {
        return false;
    }
    // NB: Whitespace gives its own soft wrap opportunities.
    if (last <= 0x7f && is_ascii_space(last)) || (first <= 0x7f && is_ascii_space(first)) {
        return false;
    }
    // NB: Only the number of regional indicators before the boundary tells whether it splits a flag, and they can
    //     reach further back than the context below.
    if regional_indicators_before > 0 && is_regional_indicator(code_point_at(after, 0)) {
        return regional_indicators_before.is_multiple_of(2);
    }
    // NB: A few code points on each side of the boundary are enough context to find a soft wrap opportunity there.
    const CONTEXT_LENGTH: usize = 8;
    let mut before_start = before.len().saturating_sub(CONTEXT_LENGTH);
    if before_start > 0 && is_utf16_low_surrogate(before[before_start]) {
        before_start -= 1;
    }
    let mut after_end = after.len().min(CONTEXT_LENGTH);
    if after_end < after.len() && is_utf16_low_surrogate(after[after_end]) {
        after_end += 1;
    }
    let mut text = Vec::with_capacity(before.len() - before_start + after_end + 1);
    // NB: Some rules look at the code point before the last one of `before`, which can be in the text before it.
    if before_start == 0
        && let Some(code_unit) = code_unit_before
        && !is_utf16_low_surrogate(code_unit)
    {
        text.push(code_unit);
    }
    text.extend_from_slice(&before[before_start..]);
    let boundary = text.len();
    text.extend_from_slice(&after[..after_end]);
    // OPTIMIZATION: Printable ASCII on both sides needs no line segmenter, unless line-break: anywhere breaks it.
    if word_break != word_break::BREAK_ALL
        && line_break != line_break::ANYWHERE
        && let Some(is_boundary) = ascii_line_break_at(&text, boundary)
    {
        return is_boundary;
    }
    // https://drafts.csswg.org/css-text-3/#text-encoding
    // [...] intervening inline box boundaries and out-of-flow elements must be ignored.
    // NB: The chunker of a single text only looks for soft wrap opportunities between grapheme clusters, so there is
    //     none inside a grapheme cluster that spans two texts either.
    if GraphemeSegmenter::new(&text).next_boundary(boundary, true) != Some(boundary) {
        return false;
    }
    LineBreaker::new(
        &text,
        word_break,
        line_break,
        line_break_language,
        breaks_after_soft_hyphen,
    )
    .is_at_line_break_opportunity(boundary)
}

/// Whether there is a soft wrap opportunity between an atomic inline and the text after it.
pub(crate) fn soft_wrap_opportunity_after_atomic_inline(after: &[u16]) -> bool {
    let Some(&first) = after.first() else {
        return false;
    };
    // NB: Whitespace gives its own soft wrap opportunities.
    if first <= 0x7f && is_ascii_space(first) {
        return false;
    }
    // https://drafts.csswg.org/css-text-3/#line-break-details
    // [...] with the exception of U+00A0 NO-BREAK SPACE, there must be no soft wrap opportunity between atomic inlines
    // and adjacent characters belonging to the Unicode GL, WJ, or ZWJ line breaking classes.
    // AD-HOC: A combining mark stays with the atomic inline, as UAX #14 keeps it with any character before it, rather
    //         than start the next line on its own.
    let code_point = code_point_at(after, 0);
    code_point == 0x00A0
        || !matches!(
            line_break_class(code_point),
            line_break_class::GLUE
                | line_break_class::WORD_JOINER
                | line_break_class::ZERO_WIDTH_JOINER
                | line_break_class::COMBINING_MARK
        )
}

/// Whether `word-break: break-all` has a soft wrap opportunity between two characters that `word-break: normal` lacks.
fn break_all_adds_soft_wrap_opportunity(before: u32, after: u32, line_break: u8) -> bool {
    use line_break_class::*;
    // https://drafts.csswg.org/css-text-3/#valdef-word-break-break-all
    // Breaking is allowed within “words”: specifically, in addition to soft wrap opportunities allowed for normal, any
    // typographic letter units (and any typographic character units resolving to the NU (“numeric”), AL
    // (“alphabetic”), or SA (“Southeast Asian”) line breaking classes [UAX14]) are instead treated as ID (“ideographic
    // characters”) for the purpose of line-breaking.
    let is_treated_as_ideographic = |class| {
        matches!(
            class,
            ALPHABETIC
                | NUMERIC
                | AMBIGUOUS
                | COMPLEX_CONTEXT
                | IDEOGRAPHIC
                | CONDITIONAL_JAPANESE_STARTER
                | HANGUL_JAMO
        )
    };
    let before_class = line_break_class(before);
    let after_class = line_break_class(after);
    // NB: Treating a character as ID only adds soft wrap opportunities next to the classes that UAX #14 keeps with AL,
    //     HL or NU but not with ID.
    match (
        is_treated_as_ideographic(before_class),
        is_treated_as_ideographic(after_class),
    ) {
        (true, true) => true,
        (true, false) => {
            matches!(after_class, OPEN_PUNCTUATION | PREFIX_NUMERIC)
                // https://drafts.csswg.org/css-text-3/#line-break-property
                // The following breaks are allowed for loose line breaking if the preceding character belongs to the
                // Unicode line breaking class ID [UAX14] (including when the preceding character is treated as ID due
                // to word-break: break-all), and are otherwise forbidden:
                // - breaks before hyphens: ‐ U+2010, – U+2013
                || (line_break == line_break::LOOSE && matches!(after, 0x2010 | 0x2013))
        }
        (false, true) => {
            matches!(
                before_class,
                CLOSE_PUNCTUATION | BREAK_SYMBOLS | INFIX_NUMERIC_SEPARATOR | POSTFIX_NUMERIC
            ) || (before_class == HYPHEN && after_class == NUMERIC)
        }
        (false, false) => false,
    }
}

/// Finds the soft wrap opportunities of a text.
struct LineBreaker<'text> {
    text: &'text [u16],
    line_segmenter: LineSegmenter<'text>,
    /// The grapheme clusters used for chunking and for `line-break: anywhere`.
    grapheme_segmenter: std::cell::OnceCell<GraphemeSegmenter>,
    combining_run: std::cell::Cell<(usize, usize)>,
    word_break: u8,
    line_break: u8,
    breaks_after_soft_hyphen: bool,
}

impl<'text> LineBreaker<'text> {
    fn new(
        text: &'text [u16],
        word_break: u8,
        line_break: u8,
        line_break_language: LineBreakLanguage,
        breaks_after_soft_hyphen: bool,
    ) -> Self {
        Self {
            text,
            line_segmenter: LineSegmenter::new(text, line_break, line_break_language),
            grapheme_segmenter: std::cell::OnceCell::new(),
            combining_run: std::cell::Cell::new((0, 0)),
            word_break,
            line_break,
            breaks_after_soft_hyphen,
        }
    }

    fn graphemes(&self) -> &GraphemeSegmenter {
        self.grapheme_segmenter
            .get_or_init(|| GraphemeSegmenter::new(self.text))
    }

    fn next_grapheme_boundary(&self, index: usize) -> usize {
        // Word scanning can skip most code units. Don't scan the entire text to answer
        // a boundary between two simple code units. Leave CR LF to the segmenter.
        let next = index + 1;
        if next == self.text.len()
            || (self.text[index] != 0x0d
                && is_simple_grapheme_unit(self.text[index])
                && is_simple_grapheme_unit(self.text[next]))
        {
            return next;
        }
        self.graphemes().next_boundary(index, false).unwrap_or(self.text.len())
    }

    fn is_at_line_break_opportunity(&self, index: usize) -> bool {
        // https://drafts.csswg.org/css-text-3/#valdef-line-break-anywhere
        // "There is a soft wrap opportunity around every typographic character unit, including around any punctuation
        // character or preserved white spaces, or in the middle of words, disregarding any prohibition against line
        // breaks, even those introduced by characters with the GL, WJ, or ZWJ line breaking classes or mandated by the
        // 'word-break' property."
        if self.line_break == line_break::ANYWHERE {
            return index > 0 && index < self.text.len() && self.graphemes().next_boundary(index, true) == Some(index);
        }
        // https://drafts.csswg.org/css-text-3/#valdef-hyphens-none
        // Words are not hyphenated, even if characters inside the word explicitly define hyphenation opportunities.
        if !self.breaks_after_soft_hyphen && index > 0 && self.text.get(index - 1) == Some(&SOFT_HYPHEN) {
            return false;
        }
        let get_previous_code_point = || -> Option<u32> {
            if index == 0 {
                return None;
            }
            let mut cursor = index;
            let mut previous_code_point = previous_code_point_at(self.text, &mut cursor);
            if line_break_class(previous_code_point) != line_break_class::COMBINING_MARK {
                return Some(previous_code_point);
            }
            let (start, end) = self.combining_run.get();
            while cursor > 0 {
                if start <= cursor && cursor <= end {
                    cursor = start;
                }
                let before = cursor;
                previous_code_point = previous_code_point_at(self.text, &mut cursor);
                if line_break_class(previous_code_point) != line_break_class::COMBINING_MARK || cursor == 0 {
                    self.combining_run.set((before, index));
                    break;
                }
            }
            Some(previous_code_point)
        };

        let is_at_line_segmenter_boundary = || {
            if self.word_break != word_break::BREAK_ALL
                && let Some(is_boundary) = ascii_line_break_at(self.text, index)
            {
                return is_boundary;
            }
            self.line_segmenter.is_boundary(index)
        };

        match self.word_break {
            word_break::NORMAL | word_break::BREAK_WORD => is_at_line_segmenter_boundary(),
            word_break::BREAK_ALL => {
                if index >= self.text.len() {
                    return false;
                }
                if let Some(previous_code_point) = get_previous_code_point()
                    && break_all_adds_soft_wrap_opportunity(
                        previous_code_point,
                        code_point_at(self.text, index),
                        self.line_break,
                    )
                {
                    return true;
                }
                is_at_line_segmenter_boundary()
            }
            word_break::KEEP_ALL => {
                if index >= self.text.len() {
                    return false;
                }
                use line_break_class::*;
                // https://drafts.csswg.org/css-text-3/#valdef-word-break-keep-all
                // Breaking is forbidden within “words”: implicit soft wrap opportunities between typographic letter
                // units (or other typographic character units belonging to the NU, AL, AI, or ID Unicode line breaking
                // classes [UAX14]) are suppressed, [...]
                // NB: A letter in a class of its own, such as the iteration mark U+3005 (class NS), is a typographic
                //     letter unit too.
                let keeps_together = |code_point| match line_break_class(code_point) {
                    ALPHABETIC | NUMERIC | AMBIGUOUS | IDEOGRAPHIC | CONDITIONAL_JAPANESE_STARTER | HANGUL_JAMO => true,
                    OTHER => super::tree_builder::code_point_category_facts(code_point).is_letter,
                    _ => false,
                };
                if let Some(previous_code_point) = get_previous_code_point()
                    && keeps_together(previous_code_point)
                    && keeps_together(code_point_at(self.text, index))
                {
                    return false;
                }
                is_at_line_segmenter_boundary()
            }
            _ => unreachable!("invalid word-break value"),
        }
    }
}

#[derive(Clone, Copy)]
struct ChunkBoundary {
    end: usize,
    grapheme_end: usize,
}

pub fn for_each_font_run(
    fonts: &FrozenFontList,
    text: &[u16],
    bidi: Option<&bidi::BidiLine>,
    resolve: Option<&dyn Fn(u64) -> Option<libgfx_rust::font::PendingFontState>>,
    mut run: impl FnMut(usize, usize, &FontHandle),
) {
    let segmenter = std::cell::OnceCell::new();
    let level = |index| bidi.map_or(0, |line| line.level_at(index));
    let mut start = 0;
    let mut last_font: Option<Cow<'_, FontHandle>> = None;
    let mut index = 0;
    let mut grapheme_end = 0;
    while index < text.len() {
        let cp = code_point_at(text, index);
        let next = index + code_unit_length_for_code_point(cp);
        let second = (next < text.len()).then(|| code_point_at(text, next));
        let third = second.and_then(|second| {
            let after = next + code_unit_length_for_code_point(second);
            (after < text.len()).then(|| code_point_at(text, after))
        });
        let presentation = emoji_presentation_for_code_point(cp, second, third);
        let mut end = next;
        if index >= grapheme_end {
            grapheme_end = if next == text.len() || (cp < 0x300 && text[next] < 0x300) {
                next
            } else {
                segmenter
                    .get_or_init(|| GraphemeSegmenter::new(text))
                    .next_boundary(index, false)
                    .unwrap_or(text.len())
            };
            if next < grapheme_end {
                end = level_run_end(next, grapheme_end, level(index), level);
            }
        }
        let font = if end > next {
            let (font, length) = fonts.font_for_cluster(
                &text[index..end],
                presentation,
                libgfx_rust::font::CaseLanguage::Default,
                resolve,
            );
            end = index + length;
            font
        } else if let Some(resolve) = resolve {
            fonts.live_font_for_code_point(cp, presentation, resolve)
        } else {
            fonts.font_for_code_point_borrowed(cp, presentation)
        };
        if let Some(previous) = &last_font
            && (level(start) != level(index) || *previous != font)
        {
            run(start, index, previous);
            start = index;
        }
        last_font = Some(font);
        index = end;
    }
    if let Some(font) = last_font {
        run(start, text.len(), &font);
    }
}

// UAX #9 limits shaping to a single level run, even inside a grapheme cluster.
fn level_run_end(next: usize, end: usize, level: u8, level_at: impl Fn(usize) -> u8) -> usize {
    (next..end).find(|&index| level_at(index) != level).unwrap_or(end)
}

type ClusterFont<'text> = (Cow<'text, FontHandle>, usize);

struct TextChunker<'text> {
    text: &'text [u16],
    frozen_font_list: &'text FrozenFontList,
    line_breaker: LineBreaker<'text>,
    font_variant_emoji: u8,
    case_language: libgfx_rust::font::CaseLanguage,
    should_collapse_whitespace: bool,
    break_after_preserved_tabs: bool,
    should_wrap_lines: bool,
    should_respect_linebreaks: bool,
    next_forced_break: usize,
    bidi_levels: Option<&'text [u8]>,
    splits_at_orientation_changes: bool,
    autospace: u8,
    current_index: usize,
    grapheme_end: usize,
    /// The fonts of the chunks, each once, which the chunks name by index.
    fonts: &'text mut smallvec::SmallVec<[FontHandle; 1]>,
    first_font_and_ascii_code_points_it_resolves: Option<(&'text FontHandle, u128)>,
    cluster_fallbacks: HashMap<(&'text [u16], EmojiPresentation), ClusterFont<'text>>,
    first_font_covers_text: std::cell::OnceCell<bool>,
    /// ASCII letters and digits we can take together in the first font.
    word_characters: u128,
}

impl<'text> TextChunker<'text> {
    fn new(
        text: &'text [u16],
        inputs: &'text TextChunkStyle,
        bidi_levels: Option<&'text [u8]>,
        fonts: &'text mut smallvec::SmallVec<[FontHandle; 1]>,
    ) -> Self {
        let frozen_font_list = inputs
            .frozen_font_list
            .list()
            .expect("layout requires a frozen font list");
        let first_font_and_ascii_code_points_it_resolves = frozen_font_list
            .first_font_and_ascii_code_points_it_resolves_in_text_presentation()
            .filter(|_| inputs.font_variant_emoji != font_variant_emoji::EMOJI);
        let word_characters = if bidi_levels.is_some() || inputs.splits_at_orientation_changes {
            0
        } else {
            first_font_and_ascii_code_points_it_resolves.map_or(0, |(_, covered)| covered & ASCII_ALPHANUMERIC)
        };
        Self {
            text,
            frozen_font_list,
            line_breaker: LineBreaker::new(
                text,
                inputs.word_break,
                inputs.line_break,
                inputs.line_break_language,
                inputs.breaks_after_soft_hyphen,
            ),
            font_variant_emoji: inputs.font_variant_emoji,
            case_language: inputs.case_language,
            should_collapse_whitespace: matches!(
                inputs.white_space_collapse,
                white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
            ),
            break_after_preserved_tabs: inputs.white_space_collapse == white_space_collapse::BREAK_SPACES
                && inputs.should_wrap_lines,
            should_wrap_lines: inputs.should_wrap_lines,
            should_respect_linebreaks: inputs.should_respect_linebreaks,
            next_forced_break: next_forced_line_break(text, inputs.should_respect_linebreaks),
            bidi_levels,
            splits_at_orientation_changes: inputs.splits_at_orientation_changes,
            autospace: inputs.autospace,
            current_index: 0,
            grapheme_end: 0,
            fonts,
            first_font_and_ascii_code_points_it_resolves,
            cluster_fallbacks: HashMap::default(),
            first_font_covers_text: std::cell::OnceCell::new(),
            word_characters,
        }
    }

    fn current_code_point(&self) -> u32 {
        code_point_at(self.text, self.current_index)
    }

    #[inline]
    fn word_prefix_length(&self, start: usize, breaks_between_letters: bool) -> usize {
        word_prefix_to_skip(&self.text[start..], self.word_characters, |offset, unit| {
            // With break-all or anywhere only skip the ASCII characters whose
            // breaks we know how to represent together.
            !breaks_between_letters
                && self
                    .first_font_and_ascii_code_points_it_resolves
                    .is_some_and(|(first_font, _)| {
                        *self.font_for_code_point_at(start + offset, u32::from(unit)) == *first_font
                    })
        })
    }

    fn current_bidi_level(&self) -> u8 {
        self.bidi_levels.map_or(0, |levels| levels[self.current_index])
    }

    fn current_code_point_is_upright(&self) -> bool {
        self.splits_at_orientation_changes && code_point_is_upright_in_mixed_orientation(self.current_code_point())
    }

    fn cluster_font(&mut self, end: usize, code_point: u32) -> ClusterFont<'text> {
        let cluster = &self.text[self.current_index..end];
        let presentation = self.emoji_presentation_at(self.current_index, code_point);
        let key = (cluster, presentation);
        if let Some(answer) = self.cluster_fallbacks.get(&key) {
            return answer.clone();
        }
        let answer = self
            .frozen_font_list
            .font_for_cluster(cluster, presentation, self.case_language, None);
        // OPTIMIZATION: Repeated clusters that need fallback would walk the whole cascade and normalize the same
        //               prefixes each time. Keep the answers for one text, without allocating for the first font.
        if self.cluster_fallbacks.len() < 64
            && (answer.1 < cluster.len()
                || self
                    .first_font_and_ascii_code_points_it_resolves
                    .is_some_and(|(first, _)| *first != *answer.0))
        {
            self.cluster_fallbacks.insert(key, answer.clone());
        }
        answer
    }

    /// The end of the grapheme cluster at `index`, or the next forced break if that comes first: CR LF is one cluster,
    /// but a line feed that forces a break starts a chunk of its own.
    fn next_grapheme_boundary_or_forced_break(&self, index: usize) -> usize {
        let boundary = self.line_breaker.next_grapheme_boundary(index);
        if index < self.next_forced_break {
            boundary.min(self.next_forced_break)
        } else {
            boundary
        }
    }

    fn font_and_boundary(&mut self, code_point: u32) -> (Cow<'text, FontHandle>, ChunkBoundary) {
        let start = self.current_index;
        let next = start + code_unit_length_for_code_point(code_point);
        let mut end = next;
        let mut grapheme_end = self.grapheme_end;
        if start >= grapheme_end {
            grapheme_end = self.next_grapheme_boundary_or_forced_break(start);
            if next < grapheme_end && code_point != 0x0d {
                end = self.bidi_levels.map_or(grapheme_end, |levels| {
                    level_run_end(next, grapheme_end, bidi::resolved_level(levels[start]), |index| {
                        bidi::resolved_level(levels[index])
                    })
                });
            }
        }
        if end > next {
            let (font, length) = self.cluster_font(end, code_point);
            return (
                font,
                ChunkBoundary {
                    end: start + length,
                    grapheme_end,
                },
            );
        }
        (self.expected_font_for(code_point), ChunkBoundary { end, grapheme_end })
    }

    fn advance(&mut self, boundary: ChunkBoundary) {
        self.grapheme_end = boundary.grapheme_end;
        self.current_index = boundary.end;
    }

    fn is_collapsible(&self, code_point: u32) -> bool {
        // NB: A line feed that white-space-collapse: preserve-breaks keeps is a forced line break, not white space that
        //     collapses with the white space around it.
        self.should_collapse_whitespace
            && is_ascii_space(code_point)
            && !(self.should_respect_linebreaks && code_point == '\n' as u32)
    }

    fn collapses_with_previous(&self, code_point: u32) -> bool {
        self.is_collapsible(code_point)
            && self.current_index > 0
            && self.is_collapsible(code_point_at(self.text, self.current_index - 1))
    }

    fn is_at_line_break_opportunity(&self) -> bool {
        self.should_wrap_lines
            && self.current_index >= self.grapheme_end
            && self.line_breaker.is_at_line_break_opportunity(self.current_index)
    }

    fn emoji_presentation_at(&self, code_unit_offset: usize, code_point: u32) -> EmojiPresentation {
        let next_offset = code_unit_offset + code_unit_length_for_code_point(code_point);
        let next_code_point = (next_offset < self.text.len()).then(|| code_point_at(self.text, next_offset));
        let code_point_after_next = next_code_point.and_then(|next_code_point| {
            let offset_after_next = next_offset + code_unit_length_for_code_point(next_code_point);
            (offset_after_next < self.text.len()).then(|| code_point_at(self.text, offset_after_next))
        });
        // OPTIMIZATION: No code point below U+0300 has the Emoji_Presentation property, so only a variation selector
        //               or a zero width joiner can give one of them anything but the default text presentation.
        let default_presentation = if code_point < 0x300 && !matches!(next_code_point, Some(0xfe0e | 0xfe0f | 0x200d)) {
            EmojiPresentation {
                is_emoji: false,
                forced: false,
            }
        } else {
            emoji_presentation_for_code_point(code_point, next_code_point, code_point_after_next)
        };
        // OPTIMIZATION: Below U+0300, only '#', '*', the ASCII digits, U+00A9 and U+00AE have the Emoji property.
        let has_emoji_property = if code_point < 0x300 {
            matches!(code_point, 0x23 | 0x2a | 0x30..=0x39 | 0xa9 | 0xae)
        } else {
            unicode_layout_code_point_has_emoji_property(code_point)
        };
        debug_assert!(
            code_point >= 0x300 || {
                let presentation =
                    emoji_presentation_for_code_point(code_point, next_code_point, code_point_after_next);
                let has_property = unicode_layout_code_point_has_emoji_property(code_point);
                presentation.is_emoji == default_presentation.is_emoji
                    && presentation.forced == default_presentation.forced
                    && has_property == has_emoji_property
            }
        );
        if default_presentation.forced || !has_emoji_property {
            return default_presentation;
        }

        match self.font_variant_emoji {
            font_variant_emoji::TEXT => EmojiPresentation {
                is_emoji: false,
                forced: true,
            },
            font_variant_emoji::EMOJI => EmojiPresentation {
                is_emoji: true,
                forced: true,
            },
            font_variant_emoji::UNICODE => EmojiPresentation {
                is_emoji: default_presentation.is_emoji,
                forced: true,
            },
            _ => default_presentation,
        }
    }

    fn font_for_code_point_at(&self, code_unit_offset: usize, code_point: u32) -> Cow<'text, FontHandle> {
        if let Some((font, code_points)) = self.first_font_and_ascii_code_points_it_resolves
            && code_point < 128
            && code_points & (1 << code_point) != 0
            && !matches!(self.text.get(code_unit_offset + 1), Some(0xfe0e | 0xfe0f))
        {
            return Cow::Borrowed(font);
        }
        self.frozen_font_list.font_for_code_point_in_language_borrowed(
            code_point,
            self.emoji_presentation_at(code_unit_offset, code_point),
            self.case_language,
        )
    }

    fn font_for_space(&self, space_code_point: u32) -> Cow<'text, FontHandle> {
        // A space covered by the first font uses it even if other characters need fallback.
        // Only other kinds of white space need to know about the rest of the text.
        if let Some((font, code_points)) = self.first_font_and_ascii_code_points_it_resolves
            && code_points & (1 << b' ') != 0
            && (space_code_point == 0x20
                || *self.first_font_covers_text.get_or_init(|| {
                    let covered = code_points | (1 << b'\n');
                    self.text.iter().all(|&unit| unit < 128 && covered & (1 << unit) != 0)
                }))
        {
            return Cow::Borrowed(font);
        }

        // https://drafts.csswg.org/css-fonts-4/#font-matching-algorithm
        // NB: A space is matched like any other character: It takes the first font in the list whose unicode-range
        //     covers it and that has a glyph for it, rather than the font of the text next to it.
        let font = self.frozen_font_list.font_for_code_point_borrowed(
            space_code_point,
            EmojiPresentation {
                is_emoji: false,
                forced: false,
            },
        );
        if !font.is_emoji_font() {
            return font;
        }
        // AD-HOC: An emoji font listed ahead of a text font would give spaces its width, so a space skips it for the
        //         first text font with a glyph for it.
        self.frozen_font_list.font_for_code_point_borrowed(
            space_code_point,
            EmojiPresentation {
                is_emoji: false,
                forced: true,
            },
        )
    }

    fn expected_font_for(&self, code_point: u32) -> Cow<'text, FontHandle> {
        if is_interword_space(code_point) {
            self.font_for_space(code_point)
        } else if code_point == '\t' as u32 {
            // NB: A tab is drawn as a shift to a tab stop rather than as a glyph, so it takes the font that a space in
            //     its place would take, not a fallback font that happens to have a glyph for it.
            self.font_for_space(' ' as u32)
        } else {
            self.font_for_code_point_at(self.current_index, code_point)
        }
    }

    fn is_font_at_index(&self, font: &FontHandle, font_index: u16) -> bool {
        *font == self.fonts[usize::from(font_index)]
    }

    fn try_commit_chunk(
        &self,
        pending: &PendingChunk,
        end: usize,
        break_flags: ChunkBreakFlags,
        font_index: u16,
    ) -> Option<TextChunk> {
        let start = pending.start;
        let length_in_code_units = end - start;
        if length_in_code_units == 0 {
            return None;
        }
        let is_all_whitespace = self.text[start..end]
            .iter()
            .all(|unit| *unit <= 0x7f && is_ascii_space(*unit));
        Some(pending.finish(end, break_flags, font_index, is_all_whitespace))
    }

    fn collect_chunks(&mut self, chunks: &mut smallvec::SmallVec<[TextChunk; 8]>) {
        'restart: while self.current_index < self.text.len() {
            let first_code_point = self.current_code_point();
            let breaks_between_letters = self.line_breaker.line_break == line_break::ANYWHERE
                || self.line_breaker.word_break == word_break::BREAK_ALL;
            let word_end = if first_code_point == 0x20 {
                self.current_index
            } else {
                self.current_index + self.word_prefix_length(self.current_index, breaks_between_letters)
            };
            let (expected_font, mut boundary) = if word_end > self.current_index {
                let font = self
                    .first_font_and_ascii_code_points_it_resolves
                    .expect("the word uses the first font")
                    .0;
                (
                    Cow::Borrowed(font),
                    ChunkBoundary {
                        end: word_end,
                        grapheme_end: word_end,
                    },
                )
            } else {
                self.font_and_boundary(first_code_point)
            };
            let mut pending = PendingChunk {
                start: self.current_index,
                font_index: index_of_font(self.fonts, expected_font),
                bidi_level: self.current_bidi_level(),
                is_upright: self.current_code_point_is_upright(),
                broken_on_tab: false,
                grapheme_end_at_start: self.grapheme_end,
            };

            // A space between words forms a chunk of its own when wrapping or collapsing whitespace.
            // We already have its font, bidi level and orientation. Advance over the whole grapheme.
            if first_code_point == u32::from(b' ')
                && (self.should_wrap_lines || self.should_collapse_whitespace)
                && !self.collapses_with_previous(first_code_point)
            {
                self.advance(boundary);
                chunks.push(
                    self.try_commit_chunk_at_cursor(&pending, false)
                        .expect("a space is not empty"),
                );
                continue;
            }

            // ASCII letters and digits are AL and NU. With break-all or anywhere they break at every
            // interior boundary, otherwise at none. Leave the break after the word to the usual checks.
            if self.should_wrap_lines && self.current_index + 1 < word_end && breaks_between_letters {
                // Keep the interior breaks together. The iterator only needs individual letters
                // for upright text or if it decides to measure the chunks separately.
                debug_assert!(self.grapheme_end <= self.current_index + 1);
                self.current_index = word_end - 1;
                let mut letters = self
                    .try_commit_chunk_at_cursor(&pending, true)
                    .expect("a letter is not empty");
                letters.wraps = SoftWraps::AfterEach;
                chunks.push(letters);
                pending.start = self.current_index;
            }
            self.current_index = word_end;
            // The skipped word uses the first font with a single orientation and no bidi
            // levels. A space in that font ends the word without a change of run.
            while self.current_index != pending.start
                && self.should_wrap_lines
                && self.text.get(self.current_index) == Some(&0x20)
                && self
                    .first_font_and_ascii_code_points_it_resolves
                    .is_some_and(|(_, covered)| covered & (1 << b' ') != 0)
            {
                // The word scan already distinguished the word from its following space.
                chunks.push(pending.finish(
                    self.current_index,
                    ChunkBreakFlags::default(),
                    pending.font_index,
                    false,
                ));

                // If another word starts in the same font, the space is a single grapheme.
                // Keep the font and level for that word instead of looking them up again.
                pending.start = self.current_index;
                pending.grapheme_end_at_start = self.grapheme_end;
                let next_prefix_length = if breaks_between_letters {
                    0
                } else {
                    self.word_prefix_length(self.current_index + 1, false)
                };
                if next_prefix_length == 0 {
                    // A combining character may give the space a different font.
                    continue 'restart;
                }
                self.current_index += 1;
                self.grapheme_end = self.current_index;
                chunks.push(pending.finish(self.current_index, ChunkBreakFlags::default(), pending.font_index, true));
                pending.start = self.current_index;
                pending.grapheme_end_at_start = self.grapheme_end;
                self.current_index += next_prefix_length;
            }
            while self.current_index < self.text.len() {
                let code_point = self.current_code_point();

                if code_point == '\t' as u32 {
                    if let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, false) {
                        chunks.push(chunk);
                        continue 'restart;
                    }

                    pending.broken_on_tab = true;
                    let end = tab_chunk_end(self.text, self.current_index, self.break_after_preserved_tabs);
                    boundary = ChunkBoundary { end, grapheme_end: end };
                }

                if self.current_index != pending.start {
                    let (font, next) = self.font_and_boundary(code_point);
                    if !self.is_font_at_index(&font, pending.font_index)
                        && let Some(chunk) =
                            self.try_commit_chunk_at_cursor(&pending, self.is_at_line_break_opportunity())
                    {
                        chunks.push(chunk);
                        continue 'restart;
                    }
                    boundary = next;
                }

                if self.current_index == self.next_forced_break && self.current_index < self.text.len() {
                    // A preserved newline or a mandatory Unicode break ends the line.
                    // If we have accumulated some code points in the current chunk, commit them now and continue with
                    // the newline next time.
                    if let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, false) {
                        chunks.push(chunk);
                        continue 'restart;
                    }

                    // Otherwise, commit the newline!
                    self.advance(boundary);
                    self.next_forced_break = self.current_index
                        + next_forced_line_break(&self.text[self.current_index..], self.should_respect_linebreaks);
                    let chunk = self.try_commit_chunk(
                        &pending,
                        self.current_index,
                        ChunkBreakFlags {
                            has_breaking_newline: true,
                            has_breaking_tab: pending.broken_on_tab,
                            can_break_after: false,
                        },
                        pending.font_index,
                    );
                    chunks.push(chunk.expect("newline chunk must be non-empty"));
                    continue 'restart;
                }

                // If both this code point and the previous code point are collapsible, skip code points until we're at
                // a non-collapsible code point.
                if self.collapses_with_previous(code_point) {
                    let chunk = self.try_commit_chunk_at_cursor(&pending, false);

                    while self.current_index < self.next_forced_break && self.is_collapsible(self.current_code_point())
                    {
                        self.current_index = self.next_grapheme_boundary_or_forced_break(self.current_index);
                        self.grapheme_end = self.current_index;
                    }

                    if let Some(chunk) = chunk {
                        chunks.push(chunk);
                        continue 'restart;
                    }

                    continue 'restart;
                }

                // Tabs can advance the cursor past the text. Split shaping runs at direction changes independently
                // of line wrapping, while keeping the direction lookup inside the text.
                if self.current_index < self.text.len()
                    && pending.bidi_level != self.current_bidi_level()
                    && let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, self.is_at_line_break_opportunity())
                {
                    chunks.push(chunk);
                    continue 'restart;
                }

                // NB: Each chunk is typeset either upright or sideways as a whole, so split it where that changes.
                if self.current_index < self.text.len()
                    && pending.is_upright != self.current_code_point_is_upright()
                    && let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, self.is_at_line_break_opportunity())
                {
                    chunks.push(chunk);
                    continue 'restart;
                }

                // NB: The space that text-autospace inserts goes between two prepared items, so split chunks there.
                if self.autospace != 0
                    && self.current_index != pending.start
                    && self.current_index < self.text.len()
                    && autospace_may_apply_before(self.text, self.current_index, self.autospace)
                    && let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, self.is_at_line_break_opportunity())
                {
                    chunks.push(chunk);
                    continue 'restart;
                }

                // NB: Leading collapsible whitespace must be a separate chunk even when wrapping is disabled.
                if self.should_wrap_lines || (self.should_collapse_whitespace && self.current_index == pending.start) {
                    if is_ascii_space(code_point) {
                        // Whitespace encountered, and we're allowed to break on whitespace.
                        // If we have accumulated some code points in the current chunk, commit them now and continue
                        // with the whitespace next time.
                        if let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, false) {
                            chunks.push(chunk);
                            continue 'restart;
                        }

                        // Otherwise, commit the whitespace!
                        self.advance(boundary);
                        if let Some(chunk) = self.try_commit_chunk(
                            &pending,
                            self.current_index,
                            ChunkBreakFlags {
                                has_breaking_newline: false,
                                has_breaking_tab: pending.broken_on_tab,
                                can_break_after: false,
                            },
                            pending.font_index,
                        ) {
                            chunks.push(chunk);
                            continue 'restart;
                        }
                        continue;
                    }

                    // A soft break can only end a non-empty chunk. Whitespace above ends its
                    // own chunk regardless of what the line breaker says.
                    if self.current_index != pending.start
                        && self.is_at_line_break_opportunity()
                        && let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, true)
                    {
                        chunks.push(chunk);
                        continue 'restart;
                    }
                }

                self.advance(boundary);
            }

            // Commit the rest of the text.
            if let Some(chunk) = self.try_commit_chunk_at_cursor(&pending, false) {
                chunks.push(chunk);
            }
        }
    }

    // Commits everything accumulated since `pending.start` up to the cursor, if that range is non-empty.
    fn try_commit_chunk_at_cursor(&mut self, pending: &PendingChunk, can_break_after: bool) -> Option<TextChunk> {
        if self.current_index == pending.start {
            return None;
        }
        self.try_commit_chunk(
            pending,
            self.current_index,
            ChunkBreakFlags {
                has_breaking_newline: false,
                has_breaking_tab: pending.broken_on_tab,
                can_break_after,
            },
            pending.font_index,
        )
    }
}

/// The language that text of `node`, a text node or a box, is shaped in: the OpenType language system that the
/// font-language-override of `style`, the style the text is set in, names, or else the language of the node.
pub(crate) fn shaping_language(
    pass: &LayoutPass<'_>,
    node: Node,
    style: &StyleValues<'_>,
) -> libgfx_rust::text_layout::ShapingLanguage {
    if let Some(crate::css::style_value::StyleValueData::String { string, .. }) =
        style.font().font_language_override.optional_data()
    {
        let mut tag = [b' '; 4];
        for (byte, &unit) in tag.iter_mut().zip(string.units()) {
            *byte = unit as u8;
        }
        return libgfx_rust::text_layout::ShapingLanguage::from_opentype_tag(tag);
    }
    pass.arena().shaping_language(node)
}

/// Set in the text-autospace flags of text that is upright in vertical writing modes.
const AUTOSPACE_UPRIGHT: u8 = 0x80;

/// The text-autospace flags of text in `style`.
pub(super) fn autospace_flags(style: &StyleValues<'_>) -> u8 {
    let flags = style.text_autospace();
    if flags != 0
        && matches!(
            style.writing_mode(),
            writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR
        )
        && style.text_orientation() == text_orientation::UPRIGHT
    {
        return flags | AUTOSPACE_UPRIGHT;
    }
    flags
}

/// The autospace class of a unit of class `class` in text with text-autospace `flags`.
// https://drafts.csswg.org/css-text-4/#text-spacing-classes
// NB: Letters and numerals that are upright in vertical text are neither non-ideographic letters nor numerals, so no
//     space goes beside them. Upright ideographs still take space beside sideways text next to them.
pub(super) fn autospace_class_in(class: u8, flags: u8) -> u8 {
    if flags & AUTOSPACE_UPRIGHT != 0
        && matches!(
            class,
            autospace_class::NON_IDEOGRAPHIC_LETTER | autospace_class::NON_IDEOGRAPHIC_NUMERAL
        )
    {
        return 0;
    }
    class
}

impl TextChunkStyle {
    pub(super) fn for_node(pass: &LayoutPass<'_>, node: Node, parent_style: &StyleValues<'_>) -> Self {
        let frozen_font_list = parent_style.frozen_font_list();
        Self {
            letter_spacing: parent_style.letter_spacing().to_double() as f32,
            word_spacing: parent_style.word_spacing().to_double() as f32,
            should_wrap_lines: parent_style.text_wrap_mode() == text_wrap_mode::WRAP,
            should_respect_linebreaks: bidi::preserves_newlines(parent_style.white_space_collapse()),
            white_space_collapse: parent_style.white_space_collapse(),
            word_break: parent_style.word_break(),
            line_break: parent_style.line_break(),
            line_break_language: if LineBreakLanguage::matters_for(parent_style.line_break()) {
                pass.arena().text_line_break_language(node)
            } else {
                LineBreakLanguage::Other
            },
            case_language: if frozen_font_list.asks_for_small_capitals() {
                pass.arena().text_case_language(node)
            } else {
                libgfx_rust::font::CaseLanguage::Default
            },
            breaks_after_soft_hyphen: parent_style.hyphens() != hyphens::NONE,
            font_variant_emoji: parent_style.font_variant_emoji(),
            frozen_font_list: parent_style.font().frozen_font_list.clone(),
            frozen_font_list_fill_generation: frozen_font_list.fill_generation(),
            splits_at_orientation_changes: matches!(
                parent_style.writing_mode(),
                writing_mode::VERTICAL_RL | writing_mode::VERTICAL_LR
            ) && parent_style.text_orientation() == text_orientation::MIXED,
            autospace: autospace_flags(parent_style),
            shaping_language: shaping_language(pass, node, parent_style),
        }
    }
}

// Tabs occupy one UTF-16 code unit each. Other preserved whitespace is split below by collect_chunks().
fn tab_chunk_end(text: &[u16], start: usize, break_after_each_tab: bool) -> usize {
    let mut end = start + 1;
    while !break_after_each_tab && text.get(end) == Some(&u16::from(b'\t')) {
        end += 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::cjk_script_class::{CJK, NEUTRAL, OTHER};
    use super::{ASCII_ALPHANUMERIC, resolve_cjk_script_runs, tab_chunk_end, word_prefix_to_skip};

    fn classes(classes: &[u8]) -> Vec<(u8, i32)> {
        classes.iter().map(|class| (*class, 0)).collect()
    }

    #[test]
    fn a_cluster_ends_its_shaping_run_at_a_level_change_but_not_a_line_end_tag() {
        let levels = [1, 0x81, 1, 2, 2];
        assert_eq!(
            super::level_run_end(1, levels.len(), 1, |i| super::bidi::resolved_level(levels[i])),
            3
        );
    }

    #[test]
    fn punctuation_and_symbols_preserve_grapheme_boundaries_around_line_breaks() {
        let text = "“a”\r\n—€→☀\rb\n".encode_utf16().collect::<Vec<_>>();
        let segmenter = super::GraphemeSegmenter::new(&text);
        let breaker = super::LineBreaker::new(
            &text,
            super::word_break::NORMAL,
            super::line_break::ANYWHERE,
            super::LineBreakLanguage::Other,
            true,
        );
        for index in 0..text.len() {
            let expected = if index == 3 { 5 } else { index + 1 };
            assert_eq!(segmenter.next_boundary(index, false), Some(expected));
            assert_eq!(breaker.next_grapheme_boundary(index), expected);
            assert_eq!(breaker.is_at_line_break_opportunity(index), index != 0 && index != 4);
            let expected = if index == 4 { 5 } else { index };
            assert_eq!(segmenter.next_boundary(index, true), Some(expected));
        }
    }

    #[test]
    fn common_characters_take_the_script_of_the_run_they_are_in() {
        assert_eq!(
            resolve_cjk_script_runs(&classes(&[CJK, NEUTRAL, OTHER, NEUTRAL, CJK])),
            [true, true, false, false, true]
        );
    }

    #[test]
    fn leading_common_characters_take_the_script_that_follows_them() {
        assert_eq!(
            resolve_cjk_script_runs(&classes(&[NEUTRAL, NEUTRAL, CJK, OTHER])),
            [true, true, true, false]
        );
        assert_eq!(
            resolve_cjk_script_runs(&classes(&[NEUTRAL, OTHER, CJK])),
            [false, false, true]
        );
        assert_eq!(resolve_cjk_script_runs(&classes(&[NEUTRAL, NEUTRAL])), [false, false]);
    }

    #[test]
    fn a_closing_bracket_takes_the_script_of_its_opening_bracket() {
        let (open, close) = (i32::from(b'('), -i32::from(b'('));
        assert_eq!(
            resolve_cjk_script_runs(&[
                (CJK, 0),
                (NEUTRAL, open),
                (OTHER, 0),
                (NEUTRAL, close),
                (NEUTRAL, 0),
                (CJK, 0)
            ]),
            [true, true, false, true, true, true]
        );
        // A closing bracket with no opening bracket before it takes the script before it.
        assert_eq!(resolve_cjk_script_runs(&[(OTHER, 0), (NEUTRAL, close)]), [false, false]);
    }

    #[test]
    fn skip_ascii_words_without_skipping_possible_grapheme_boundaries() {
        let skip = |text: &str, mask| word_prefix_to_skip(&text.encode_utf16().collect::<Vec<_>>(), mask, |_, _| false);
        assert_eq!(skip("Ab12 def", ASCII_ALPHANUMERIC), 4);
        assert_eq!(skip("abc-def", ASCII_ALPHANUMERIC), 3);
        assert_eq!(skip("abc\u{0301}d", ASCII_ALPHANUMERIC), 2);
        assert_eq!(skip("ab1\u{fe0f}\u{20e3}", ASCII_ALPHANUMERIC), 2);
        assert_eq!(skip("abcde", ASCII_ALPHANUMERIC & !(1 << b'c')), 2);
        assert_eq!(skip("abcde", ASCII_ALPHANUMERIC), 5);
        assert_eq!(skip("abcde", 0), 0);
        assert_eq!(skip("école", ASCII_ALPHANUMERIC), 0);
    }

    #[test]
    fn skip_latin_words_only_with_known_boundaries_and_matching_fonts() {
        let skip = |text: &str| {
            word_prefix_to_skip(
                &text.encode_utf16().collect::<Vec<_>>(),
                ASCII_ALPHANUMERIC,
                |_, unit| unit != 0xf6,
            )
        };
        assert_eq!(skip("était là"), 5);
        assert_eq!(skip("l’œil"), 5);
        assert_eq!(skip("été "), 3);
        assert_eq!(skip("l’ "), 0);
        assert_eq!(skip("a×b"), 0);
        assert_eq!(skip("numéro\u{301}"), 5);
        assert_eq!(skip("é\u{301}"), 0);
        assert_eq!(skip("öfter"), 0);
        assert_eq!(skip("aböc"), 1);
        assert_eq!(skip("café\u{301}"), 2);

        let word = "l’œil".encode_utf16().collect::<Vec<_>>();
        assert_eq!(
            word_prefix_to_skip(&word, ASCII_ALPHANUMERIC, |_, unit| unit != 0x2019),
            0
        );
        let accented = "été".encode_utf16().collect::<Vec<_>>();
        assert_eq!(word_prefix_to_skip(&accented, 0, |_, _| true), 0);
    }

    #[test]
    fn take_trailing_ascii_punctuation_only_with_a_known_boundary() {
        let skip = |text: &str, extend| {
            word_prefix_to_skip(&text.encode_utf16().collect::<Vec<_>>(), ASCII_ALPHANUMERIC, |_, _| {
                extend
            })
        };
        assert_eq!(skip("word, more", true), 5);
        assert_eq!(skip("word. more", true), 5);
        assert_eq!(skip("word! more", false), 4);
        assert_eq!(skip("a.b", true), 1);
        assert_eq!(skip("a.\u{301} ", true), 1);
        assert_eq!(skip(". ", true), 0);
        assert_eq!(skip("a\t ", true), 1);
    }

    #[test]
    fn latin_word_boundaries_leave_punctuation_to_the_segmenter() {
        let inside = |text: &str, index| super::inside_latin_word(&text.encode_utf16().collect::<Vec<_>>(), index);
        assert!(inside("été", 1));
        assert!(inside("l’œil", 1));
        assert!(inside("l’œil", 2));
        assert!(!inside("’il", 1));
        assert!(!inside("l’", 1));
        assert!(!inside("a’’b", 2));
        assert!(!inside("a×b", 1));
        assert!(!inside("a÷b", 2));
        assert!(!inside("é\u{ad}e", 2));
    }

    #[test]
    fn latin_line_breaks_need_no_more_than_the_characters_around_them() {
        let breaks = |text: &str| {
            let text = text.encode_utf16().collect::<Vec<_>>();
            (0..=text.len())
                .map(|index| super::latin_line_break_at(&text, index))
                .collect::<Vec<_>>()
        };
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(breaks("“é!”"), [None, no, no, no, None]);
        assert_eq!(breaks("«à»,"), [None, no, no, no, None]);
        assert_eq!(breaks("é—é"), [None, yes, yes, None]);
        assert_eq!(breaks(",—”"), [None, yes, no, None]);
        assert_eq!(breaks("——1"), [None, no, yes, None]);
        assert_eq!(breaks("t-ê"), [None, no, yes, None]);
        assert_eq!(breaks("-ê"), [None, None, None]);
        assert_eq!(breaks(".-ê"), [None, no, None, None]);
        assert_eq!(breaks("!é"), [None, None, None]);
        assert_eq!(breaks("é é"), [None, None, None, None]);
    }

    #[test]
    fn preserved_tab_chunk_boundaries_respect_break_spaces() {
        let text: Vec<_> = "\t\t\tX".encode_utf16().collect();
        assert_eq!(tab_chunk_end(&text, 0, true), 1);
        assert_eq!(tab_chunk_end(&text, 1, true), 2);
        assert_eq!(tab_chunk_end(&text, 2, true), 3);
        // pre/pre-wrap and nowrap retain the existing tab-run grouping.
        assert_eq!(tab_chunk_end(&text, 0, false), 3);
        assert_eq!(tab_chunk_end(&text, 2, false), 3);
        assert_eq!(tab_chunk_end(&[u16::from(b'\t')], 0, true), 1);
    }
}
