/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text of a 2D context: shaping it across the fonts of the cascade of the font of the context, laying it out
//! as the text preparation algorithm does, and its outlines.

use ak::unicode_utils;
use libgfx_rust::font::{
    EmojiPresentation, FontHandle, FrozenFontList, code_point_ends_emoji_zwj_element,
    code_point_extends_emoji_sequence, emoji_presentation_for_code_point,
};
use libgfx_rust::path::{GlyphRun, Path};
use libgfx_rust::text_layout::{GlyphBuffer, ShapingLanguage, TextType, shape_text as shape_text_in_font};
use libgfx_rust::{AffineTransform, FloatPoint};

use super::context::multiply_transforms;
use super::drawing_state::DrawingState;
use crate::css::font_face::resolve_pending_face;
use crate::html::canvas_rendering_context2d::{CanvasTextAlign, CanvasTextBaseline};

/// A run of the text that one font of the cascade shapes.
pub(crate) struct ShapedRun {
    pub(crate) font: FontHandle,
    pub(crate) glyphs: GlyphBuffer,
    pub(crate) width: f32,
    visual_index: i32,
}

/// The code point at `index` and its length in code units, a lone surrogate standing for itself.
fn code_point_at(text: &[u16], index: usize) -> (u32, usize) {
    let code_point = unicode_utils::code_point_at(text, index);
    (code_point, unicode_utils::code_unit_length_for_code_point(code_point))
}

/// The text shaped from the baseline start, with a run for each part of it that one font of the cascade draws, as
/// Gfx::shape_text() shapes it across a Gfx::FontCascadeList.
pub(crate) fn shape_text(
    fonts: &FrozenFontList,
    text: &[u16],
    is_rtl: bool,
    baseline_start: FloatPoint,
    letter_spacing: f32,
    word_spacing: f32,
) -> Vec<ShapedRun> {
    const ZERO_WIDTH_JOINER: u32 = 0x200d;
    // The presentation the code point at `index` has: Its default one, or the one a variation selector after it asks
    // for.
    let presentation_at = |index: usize, code_point: u32, length: usize| -> EmojiPresentation {
        let next = (index + length < text.len()).then(|| code_point_at(text, index + length));
        let code_point_after_next = next.and_then(|(_, next_length)| {
            let index_after_next = index + length + next_length;
            (index_after_next < text.len()).then(|| code_point_at(text, index_after_next).0)
        });
        emoji_presentation_for_code_point(
            code_point,
            next.map(|(next_code_point, _)| next_code_point),
            code_point_after_next,
        )
    };

    let mut runs = Vec::new();
    if text.is_empty() {
        return runs;
    }

    let bidi = libweb_rust::BidiLine::resolve(text, is_rtl);
    let mut add_run = |start: usize, end: usize, font: &FontHandle| {
        let text_type = match &bidi {
            Some(line) if line.is_rtl_at(start) => TextType::Rtl,
            Some(_) => TextType::Ltr,
            None => TextType::Common,
        };
        let shaped = shape_text_in_font(
            font,
            &text[start..end],
            text_type,
            0.0,
            letter_spacing,
            word_spacing,
            ShapingLanguage::default(),
        );
        runs.push(ShapedRun {
            font: font.clone(),
            width: shaped.width(),
            glyphs: shaped.into_glyphs(),
            visual_index: bidi.as_ref().map_or(0, |line| line.visual_index(start)),
        });
    };

    let (first_code_point, first_length) = code_point_at(text, 0);
    let mut last_font = fonts
        .live_font_for_code_point(
            first_code_point,
            presentation_at(0, first_code_point, first_length),
            &resolve_pending_face,
        )
        .into_owned();
    let mut run_start = 0;
    let mut previous_code_point = first_code_point;
    let mut joiner_joins_emoji = false;
    let mut index = first_length;
    while index < text.len() {
        let (code_point, length) = code_point_at(text, index);
        // NB: A variation selector and a joiner go with the character they follow. And the font that draws that
        //     character draws the rest of its sequence too, as far as it has the glyphs: What extends the sequence,
        //     and what a joiner joins to it. A joiner after a character that's no emoji joins nothing, and neither
        //     does one before a character with a variation selector that asks for its text presentation: Those are no
        //     part of an emoji sequence.
        if code_point == ZERO_WIDTH_JOINER {
            // NB: A pictograph that defaults to text presentation ends an emoji ZWJ element too, when the joiner
            //     joins it to another pictograph.
            let joined_code_point = (index + length < text.len()).then(|| code_point_at(text, index + length).0);
            joiner_joins_emoji = code_point_ends_emoji_zwj_element(previous_code_point)
                || emoji_presentation_for_code_point(previous_code_point, Some(code_point), joined_code_point).is_emoji;
        }
        let presentation = presentation_at(index, code_point, length);
        let is_joined = previous_code_point == ZERO_WIDTH_JOINER
            && joiner_joins_emoji
            && (presentation.is_emoji || !presentation.forced);
        let stays_in_run = matches!(code_point, 0xfe0e | 0xfe0f | ZERO_WIDTH_JOINER)
            || ((code_point_extends_emoji_sequence(code_point) || is_joined) && last_font.contains_glyph(code_point));
        let level_changed = bidi
            .as_ref()
            .is_some_and(|line| line.level_at(index) != line.level_at(run_start));
        if level_changed || !stays_in_run {
            let font = fonts.live_font_for_code_point(code_point, presentation, &resolve_pending_face);
            if level_changed || *font != last_font {
                add_run(run_start, index, &last_font);
                last_font = font.into_owned();
                run_start = index;
            }
        }
        previous_code_point = code_point;
        index += length;
    }
    add_run(run_start, text.len(), &last_font);

    if bidi.is_some() {
        runs.sort_unstable_by_key(|run| run.visual_index);
    }
    let mut position = baseline_start;
    for run in &mut runs {
        if position.x != 0.0 || position.y != 0.0 {
            run.glyphs.update_positions(|_, x, y| {
                *x += position.x;
                *y += position.y;
            });
        }
        position.x += run.width;
    }
    runs
}

/// The outlines of the glyphs of the runs, as one path.
pub(crate) fn path_of_runs(runs: &[ShapedRun]) -> Path {
    let glyph_runs: Vec<GlyphRun> = runs
        .iter()
        .map(|run| GlyphRun {
            font: run.font.clone(),
            glyphs: run.glyphs.clone(),
        })
        .collect();
    Path::from_glyph_runs(&glyph_runs)
}

/// How far the top of the font's em square is above the alphabetic baseline, and its bottom below it. The em square is
/// as tall as the font size, and it's divided at the baseline in the same proportion as the font's ascent and descent.
pub(crate) fn em_square_ascent_and_descent(font: &FontHandle) -> (f32, f32) {
    let facts = font.facts();
    let font_height = facts.metrics.ascent + facts.metrics.descent;
    let ascent = if font_height > 0.0 {
        facts.pixel_size * facts.metrics.ascent / font_height
    } else {
        facts.pixel_size / 2.0
    };
    (ascent, facts.pixel_size - ascent)
}

/// The distance from the alphabetic baseline down to the baseline that textBaseline names, in the metrics of the
/// first font of the cascade, https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-textbaseline
pub(crate) fn baseline_offset(text_baseline: CanvasTextBaseline, first_font: &FontHandle) -> f32 {
    let ascent = first_font.facts().metrics.ascent;
    let descent = first_font.facts().metrics.descent;
    let (em_ascent, em_descent) = em_square_ascent_and_descent(first_font);
    match text_baseline {
        // "The top of the em square"
        CanvasTextBaseline::Top => em_ascent,
        CanvasTextBaseline::Hanging => ascent * 0.8,
        // "The middle of the em square"
        CanvasTextBaseline::Middle => (em_ascent - em_descent) / 2.0,
        CanvasTextBaseline::Alphabetic => 0.0,
        CanvasTextBaseline::Ideographic => -descent,
        // "The bottom of the em square"
        CanvasTextBaseline::Bottom => -em_descent,
    }
}

fn translation(x: f32, y: f32) -> AffineTransform {
    AffineTransform::new(1.0, 0.0, 0.0, 1.0, x, y)
}

/// How far the left edge of an inline box of the width is to the right of the anchor point, which textAlign and
/// the direction of the text determine, https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-textalign
pub(crate) fn horizontal_alignment_offset(text_align: CanvasTextAlign, is_rtl: bool, text_width: f32) -> f32 {
    // The direction affects how "start" and "end" are interpreted:
    // - "ltr": start=left, end=right
    // - "rtl": start=right, end=left
    match text_align {
        // Center alignment is the same regardless of direction.
        CanvasTextAlign::Center => -text_width / 2.0,
        // In RTL, "start" means right-aligned. In LTR, it means left-aligned, which needs no translation.
        CanvasTextAlign::Start if is_rtl => -text_width,
        // In LTR, "end" means right-aligned. In RTL, it means left-aligned, which needs no translation.
        CanvasTextAlign::End if !is_rtl => -text_width,
        // Explicit "left" and "right" alignments ignore direction.
        CanvasTextAlign::Right => -text_width,
        CanvasTextAlign::Start | CanvasTextAlign::End | CanvasTextAlign::Left => 0.0,
    }
}

/// Where text of the width goes relative to the point that it is drawn at, and how much it is condensed to fit in the
/// maximum width. The text starts at x, around which it is condensed.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the transform is in floats, as the C++ had it"
)]
pub(crate) fn text_transform(
    state: &DrawingState,
    is_rtl: bool,
    first_font: &FontHandle,
    x: f32,
    mut text_width: f32,
    max_width: Option<f64>,
) -> AffineTransform {
    let mut transform = AffineTransform::identity();

    // https://html.spec.whatwg.org/multipage/canvas.html#text-preparation-algorithm:
    // 9. If maxWidth was provided and the hypothetical width of the inline box in the hypothetical line box is greater
    //    than maxWidth CSS pixels, then change font to have a more condensed font (if one is available or if a
    //    reasonably readable one can be synthesized by applying a horizontal scale factor to the font) or a smaller
    //    font, and return to the previous step.
    if let Some(max_width) = max_width
        && text_width > max_width as f32
    {
        let horizontal_scale = max_width as f32 / text_width;
        transform = AffineTransform::new(horizontal_scale, 0.0, 0.0, 1.0, x - horizontal_scale * x, 0.0);
        text_width *= horizontal_scale;
    }

    // Apply text align
    let alignment_offset = horizontal_alignment_offset(state.text_align, is_rtl, text_width);
    if alignment_offset != 0.0 {
        transform = multiply_transforms(translation(alignment_offset, 0.0), transform);
    }

    // Apply text baseline
    // https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-textbaseline
    let baseline_y_offset = baseline_offset(state.text_baseline, first_font);
    if baseline_y_offset != 0.0 {
        transform = multiply_transforms(translation(0.0, baseline_y_offset), transform);
    }

    transform
}

/// https://infra.spec.whatwg.org/#ascii-whitespace
fn is_ascii_whitespace(code_unit: u16) -> bool {
    matches!(code_unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// The text with every ASCII whitespace replaced by a U+0020 SPACE, step 2 of the text preparation algorithm.
pub(crate) fn replace_ascii_whitespace(text: &[u16]) -> Vec<u16> {
    text.iter()
        .map(|&code_unit| {
            if is_ascii_whitespace(code_unit) {
                0x20
            } else {
                code_unit
            }
        })
        .collect()
}
