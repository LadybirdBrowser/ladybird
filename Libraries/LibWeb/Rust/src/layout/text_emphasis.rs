/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The marks that text-emphasis sets beside each character of a text.
//! https://drafts.csswg.org/css-text-decor-4/#emphasis-marks

use super::line_builder::font_metric_in_whole_pixels;
use super::tree_builder::{general_category::*, unicode_layout_general_category};
use crate::css::css_enums::{keyword, writing_mode};
use crate::css::css_pixels::CssPixels;
use crate::css::style_value::StyleValueData;
use crate::layout::ComputedValuesView;
use crate::layout::text_chunker::GraphemeSegmenter;
use ak::unicode_utils::code_point_at;
use libgfx_rust::font::FontHandle;

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-style-property
/// Whether the character that starts at the code unit `start` of `text` is marked.
pub(crate) fn character_takes_emphasis_mark(text: &[u16], start: usize) -> bool {
    let category_at = |offset| unicode_layout_general_category(code_point_at(text, offset));
    let code_point = code_point_at(text, start);
    match category_at(start) {
        // "Word separators or other characters that belong to the Unicode separator classes (Z*). (But note that
        //  emphasis marks are drawn for a space that combines with any combining characters.)"
        LINE_SEPARATOR | PARAGRAPH_SEPARATOR => false,
        SPACE_SEPARATOR => {
            start + 1 < text.len()
                && matches!(
                    category_at(start + 1),
                    NON_SPACING_MARK | ENCLOSING_MARK | COMBINING_SPACING_MARK
                )
        }
        // "Punctuation--specifically, any characters that belong to the Unicode P* general category and do not NFKD
        //  normalize to any of the following symbols"
        DASH_PUNCTUATION
        | START_PUNCTUATION
        | END_PUNCTUATION
        | CONNECTOR_PUNCTUATION
        | OTHER_PUNCTUATION
        | INITIAL_PUNCTUATION
        | FINAL_PUNCTUATION => {
            const MARKED_PUNCTUATION: [u32; 23] = [
                0x0023, 0x0025, 0x0026, 0x0040, 0x00a7, 0x00b6, 0x0609, 0x060a, 0x066a, 0x2030, 0x2031, 0x204a, 0x204b,
                0x2053, 0x303d, 0xfe5f, 0xfe60, 0xfe6a, 0xfe6b, 0xff03, 0xff05, 0xff06, 0xff20,
            ];
            MARKED_PUNCTUATION.contains(&code_point)
        }
        // "Characters belonging to the Unicode classes for control codes and unassigned characters (Cc, Cf, Cn)."
        UNASSIGNED | CONTROL | FORMAT => false,
        _ => true,
    }
}

/// Whether text in `style` has emphasis marks.
pub(crate) fn text_is_marked(style: ComputedValuesView<'_>) -> bool {
    !matches!(
        style.text_emphasis_style(),
        StyleValueData::Keyword { keyword: keyword::NONE }
    )
}

/// The mark an inline box sets beside each character of its text.
pub(crate) struct EmphasisMark {
    pub(crate) text: smallvec::SmallVec<[u16; 4]>,
    pub(crate) font: FontHandle,
    /// The font whose metrics space the marks: as for ruby annotations, it's the element's first available one, whichever
    /// font has the glyph of the mark.
    metrics_font: FontHandle,
    /// Whether the marks are on the line-over side of the text, or else on its line-under side.
    pub(crate) is_over: bool,
}

impl EmphasisMark {
    pub(crate) fn of(style: ComputedValuesView<'_>) -> Option<Self> {
        Self::in_writing_mode(style, style.writing_mode())
    }

    /// The mark of text in `style`, in a line of the writing mode `writing_mode`: a horizontal-in-vertical composition
    /// is marked in the vertical line it's in, although its own text is horizontal.
    pub(crate) fn in_writing_mode(style: ComputedValuesView<'_>, writing_mode: u8) -> Option<Self> {
        let text = mark_text(style.text_emphasis_style())?;
        let code_point = char::decode_utf16(text.iter().copied())
            .next()?
            .map_or(0xfffd, u32::from);
        let font = style.frozen_font_list().font_for_code_point(
            code_point,
            libgfx_rust::font::emoji_presentation_for_code_point(code_point, None, None),
        );
        Some(Self {
            text,
            font: font.emphasis_mark_variant().clone(),
            metrics_font: style.first_available_font().emphasis_mark_variant().clone(),
            is_over: is_over(style, writing_mode),
        })
    }

    pub(crate) fn ascent(&self) -> CssPixels {
        font_metric_in_whole_pixels(self.metrics_font.facts().metrics.ascent)
    }

    pub(crate) fn descent(&self) -> CssPixels {
        font_metric_in_whole_pixels(self.metrics_font.facts().metrics.descent)
    }

    pub(crate) fn block_size(&self) -> CssPixels {
        self.ascent() + self.descent()
    }
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-style-property
fn mark_text(style: &StyleValueData) -> Option<smallvec::SmallVec<[u16; 4]>> {
    let (is_open, shape) = match style {
        StyleValueData::Keyword { keyword: keyword::NONE } => return None,
        StyleValueData::Keyword { keyword: shape } => (false, *shape),
        StyleValueData::ValueList { values, .. } => match values.as_slice() {
            [_, shape] => match shape.data() {
                StyleValueData::Keyword { keyword: shape } => (true, *shape),
                _ => unreachable!("a computed text-emphasis-style has a keyword for its shape"),
            },
            _ => unreachable!("a computed text-emphasis-style list is open and a shape"),
        },
        // "Display the given string as marks. Authors should not specify more than one character in <string>. The UA
        //  may truncate or ignore strings consisting of more than one grapheme cluster."
        StyleValueData::String { string, .. } => {
            let text: Vec<u16> = string.to_vec();
            let end = GraphemeSegmenter::new(&text).next_boundary(0, false)?;
            return Some(text[..end].into());
        }
        _ => unreachable!("a computed text-emphasis-style is a keyword, open and a shape, or a string"),
    };
    let (filled, open) = match shape {
        keyword::DOT => (0x2022, 0x25e6),
        keyword::CIRCLE => (0x25cf, 0x25cb),
        keyword::DOUBLE_CIRCLE => (0x25c9, 0x25ce),
        keyword::TRIANGLE => (0x25b2, 0x25b3),
        keyword::SESAME => (0xfe45, 0xfe46),
        _ => unreachable!("a computed text-emphasis-style names a shape"),
    };
    Some(smallvec::smallvec![if is_open { open } else { filled }])
}

// https://drafts.csswg.org/css-text-decor-4/#text-emphasis-position-property
fn is_over(style: ComputedValuesView<'_>, writing_mode: u8) -> bool {
    let (is_under, is_left) = match style.text_emphasis_position() {
        StyleValueData::Keyword { keyword: horizontal } => (*horizontal == keyword::UNDER, false),
        StyleValueData::ValueList { values, .. } => {
            let has = |code| {
                values
                    .as_slice()
                    .iter()
                    .any(|value| matches!(value.data(), StyleValueData::Keyword { keyword } if *keyword == code))
            };
            (has(keyword::UNDER), has(keyword::LEFT))
        }
        _ => unreachable!("a computed text-emphasis-position is a keyword or two"),
    };
    // NB: The sideways writing modes go by right and left, as in other engines, rather than by over and under.
    match writing_mode {
        writing_mode::HORIZONTAL_TB => !is_under,
        // NB: The line-over side is on the left here, and on the right in the other vertical writing modes.
        writing_mode::SIDEWAYS_LR => is_left,
        _ => !is_left,
    }
}
