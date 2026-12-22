/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The metrics of a face at the size and the variations of a font.

use crate::face::Face;
use crate::harfbuzz::{self, HarfBuzzFont, tag};
use crate::text_shaping::TEXT_SHAPING_RESOLUTION;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

/// The metrics of a font in pixels, as a `Gfx::FontPixelMetrics`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FfiFontPixelMetrics {
    pub x_height: f32,
    pub cap_height: f32,
    pub advance_of_ascii_zero: f32,
    pub alphabetic_baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub average_character_advance: f32,
    pub maximum_character_advance: f32,
}

fn pixel_metrics(face: &Face, font: &HarfBuzzFont, pixel_size: f32, is_system_font: bool) -> FfiFontPixelMetrics {
    let vertical_metrics = &face.facts().vertical_metrics;
    let units_per_em = f32::from(face.facts().units_per_em);
    let font_units_to_pixels = |units: f32| units / units_per_em * pixel_size;
    // A metric in font units at the default coordinates, moved by the variations of the font.
    let metric = |value: i32, metrics_tag| font_units_to_pixels(value as f32 + font.metric_variation(metrics_tag));

    let mut metrics = FfiFontPixelMetrics {
        ascent: metric(vertical_metrics.ascender, harfbuzz::OT_METRICS_TAG_HORIZONTAL_ASCENDER),
        descent: -metric(
            vertical_metrics.descender,
            harfbuzz::OT_METRICS_TAG_HORIZONTAL_DESCENDER,
        ),
        line_gap: metric(vertical_metrics.line_gap, harfbuzz::OT_METRICS_TAG_HORIZONTAL_LINE_GAP).max(0.0),
        ..Default::default()
    };

    let os2 = face.table(tag(*b"OS/2"));
    let os2 = os2.reader();
    let hhea = face.table(tag(*b"hhea"));
    let hhea = hhea.reader();
    if cfg!(target_os = "linux") && is_system_font {
        // INTEROP: Use FreeType's enclosing pixel sizes for Linux system fonts with legacy horizontal metrics.
        // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#fsselection
        const USE_TYPO_METRICS: u16 = 1 << 7;
        let requested_typo_metrics = os2.contains(62, 2) && os2.u16_at(62) & USE_TYPO_METRICS != 0;
        let hhea_has_metrics = hhea.contains(4, 4) && (hhea.i16_at(4) != 0 || hhea.i16_at(6) != 0);
        if !requested_typo_metrics && hhea_has_metrics {
            // NB: FreeType rounds the line height to the nearest pixel as a whole, so the line gap is what's left of it
            //     once the ascent and descent take their enclosing pixel sizes.
            let line_height = (metrics.ascent + metrics.descent + metrics.line_gap).round();
            let enclosing_size =
                |size: f32| ((size * TEXT_SHAPING_RESOLUTION).round() / TEXT_SHAPING_RESOLUTION).ceil();
            metrics.ascent = enclosing_size(metrics.ascent);
            metrics.descent = enclosing_size(metrics.descent);
            metrics.line_gap = (line_height - metrics.ascent - metrics.descent).max(0.0);
        }
    }

    let (_, y_scale) = font.scale();
    let height_of_glyph = |character: char| {
        if y_scale <= 0 {
            return None;
        }
        let extents = font.glyph_extents(font.nominal_glyph(character.into())?)?;
        (extents.y_bearing > 0).then(|| extents.y_bearing as f32 * pixel_size / y_scale as f32)
    };

    // https://drafts.csswg.org/css-values-4/#ex
    // In the cases where it is impossible or impractical to determine the x-height, a value of 0.5em must be assumed.
    metrics.x_height = if vertical_metrics.x_height != 0 {
        metric(vertical_metrics.x_height, harfbuzz::OT_METRICS_TAG_X_HEIGHT)
    } else {
        height_of_glyph('x').unwrap_or(pixel_size / 2.0)
    };

    // https://drafts.csswg.org/css-values-4/#cap
    // In the cases where it is impossible or impractical to determine the cap-height, the font's ascent must be used.
    // NB: A font whose OS/2 table doesn't give its cap height has it measured from the top of its "H" glyph instead.
    metrics.cap_height = match font.metric(harfbuzz::OT_METRICS_TAG_CAP_HEIGHT) {
        Some(cap_height) if cap_height > 0 => cap_height as f32 / TEXT_SHAPING_RESOLUTION,
        _ => height_of_glyph('H').unwrap_or(metrics.ascent),
    };

    // https://learn.microsoft.com/en-us/typography/opentype/spec/base
    if let Some(alphabetic_baseline) = font.horizontal_baseline(harfbuzz::OT_LAYOUT_BASELINE_TAG_ROMAN) {
        metrics.alphabetic_baseline = alphabetic_baseline as f32 / TEXT_SHAPING_RESOLUTION;
    }

    // https://drafts.csswg.org/css-values-4/#ch
    // The advance of the glyph that shaping uses for "0". In the cases where it is impossible or impractical to
    // determine the measure of the "0" glyph, it must be assumed to be 0.5em wide.
    metrics.advance_of_ascii_zero = font.nominal_glyph('0'.into()).map_or(pixel_size / 2.0, |glyph| {
        font.horizontal_advance(glyph) as f32 / TEXT_SHAPING_RESOLUTION
    });

    let design_units_to_pixels = pixel_size / units_per_em;
    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#xavgcharwidth
    if os2.contains(2, 2) {
        metrics.average_character_advance = f32::from(os2.i16_at(2).max(0)) * design_units_to_pixels;
    }
    // https://learn.microsoft.com/en-us/typography/opentype/spec/hhea
    if hhea.contains(10, 2) {
        metrics.maximum_character_advance = f32::from(hhea.u16_at(10)) * design_units_to_pixels;
    }
    metrics
}

/// Writes the metrics of a font of the face at a size in pixels to `metrics`.
///
/// # Safety
/// `harfbuzz_font` must be a live `hb_font_t` of the face.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_rust_pixel_metrics(
    face: &Face,
    harfbuzz_font: *mut c_void,
    pixel_size: f32,
    is_system_font: bool,
    metrics: &mut FfiFontPixelMetrics,
) {
    // SAFETY: Guaranteed by the caller, whose reference this does not release.
    let font = ManuallyDrop::new(unsafe { HarfBuzzFont::adopt(harfbuzz_font.cast()) });
    *metrics = pixel_metrics(face, &font, pixel_size, is_system_font);
}
