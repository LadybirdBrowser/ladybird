/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The metrics of a face at the size and the variations of a font.

use crate::face::Face;
use crate::harfbuzz::{self, HbFont, HbGlyphExtents, tag};
use crate::text_shaping::TEXT_SHAPING_RESOLUTION;
use std::ffi::{c_int, c_void};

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

/// # Safety
///
/// `font` must be a live HarfBuzz font of the face.
unsafe fn pixel_metrics(face: &Face, font: *mut HbFont, pixel_size: f32, is_system_font: bool) -> FfiFontPixelMetrics {
    let vertical_metrics = &face.facts().vertical_metrics;
    let units_per_em = f32::from(face.facts().units_per_em);
    let font_units_to_pixels = |units: f32| units / units_per_em * pixel_size;
    // SAFETY, for these and for the rest of the function: the caller guarantees that the font is live, and HarfBuzz
    // writes only to locals.
    let variation = |metrics_tag| unsafe { harfbuzz::hb_ot_metrics_get_variation(font, metrics_tag) };
    let nominal_glyph = |character: char| {
        let mut glyph_id = 0;
        // SAFETY: See above.
        (unsafe { harfbuzz::hb_font_get_nominal_glyph(font, character.into(), &raw mut glyph_id) } != 0)
            .then_some(glyph_id)
    };

    let mut metrics = FfiFontPixelMetrics {
        ascent: font_units_to_pixels(
            vertical_metrics.ascender as f32 + variation(harfbuzz::OT_METRICS_TAG_HORIZONTAL_ASCENDER),
        ),
        descent: -font_units_to_pixels(
            vertical_metrics.descender as f32 + variation(harfbuzz::OT_METRICS_TAG_HORIZONTAL_DESCENDER),
        ),
        line_gap: font_units_to_pixels(
            vertical_metrics.line_gap as f32 + variation(harfbuzz::OT_METRICS_TAG_HORIZONTAL_LINE_GAP),
        )
        .max(0.0),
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

    let mut x_scale: c_int = 0;
    let mut y_scale: c_int = 0;
    // SAFETY: See above.
    unsafe { harfbuzz::hb_font_get_scale(font, &raw mut x_scale, &raw mut y_scale) };
    let height_of_glyph = |character| {
        if y_scale <= 0 {
            return None;
        }
        let glyph_id = nominal_glyph(character)?;
        let mut extents = HbGlyphExtents::default();
        // SAFETY: See above.
        let found = unsafe { harfbuzz::hb_font_get_glyph_extents(font, glyph_id, &raw mut extents) } != 0;
        (found && extents.y_bearing > 0).then(|| extents.y_bearing as f32 * pixel_size / y_scale as f32)
    };

    // https://drafts.csswg.org/css-values-4/#ex
    // In the cases where it is impossible or impractical to determine the x-height, a value of 0.5em must be assumed.
    metrics.x_height = if vertical_metrics.x_height != 0 {
        font_units_to_pixels(vertical_metrics.x_height as f32 + variation(harfbuzz::OT_METRICS_TAG_X_HEIGHT))
    } else {
        height_of_glyph('x').unwrap_or(pixel_size / 2.0)
    };

    // https://drafts.csswg.org/css-values-4/#cap
    // In the cases where it is impossible or impractical to determine the cap-height, the font's ascent must be used.
    // NB: A font whose OS/2 table doesn't give its cap height has it measured from the top of its "H" glyph instead.
    let mut cap_height = 0;
    // SAFETY: See above.
    let has_cap_height = unsafe {
        harfbuzz::hb_ot_metrics_get_position(font, harfbuzz::OT_METRICS_TAG_CAP_HEIGHT, &raw mut cap_height) != 0
    };
    metrics.cap_height = if has_cap_height && cap_height > 0 {
        cap_height as f32 / TEXT_SHAPING_RESOLUTION
    } else {
        height_of_glyph('H').unwrap_or(metrics.ascent)
    };

    // https://learn.microsoft.com/en-us/typography/opentype/spec/base
    let mut alphabetic_baseline = 0;
    // SAFETY: See above.
    let has_alphabetic_baseline = unsafe {
        harfbuzz::hb_ot_layout_get_baseline(
            font,
            harfbuzz::OT_LAYOUT_BASELINE_TAG_ROMAN,
            harfbuzz::DIRECTION_LTR,
            tag(*b"DFLT"),
            tag(*b"dflt"),
            &raw mut alphabetic_baseline,
        ) != 0
    };
    if has_alphabetic_baseline {
        metrics.alphabetic_baseline = alphabetic_baseline as f32 / TEXT_SHAPING_RESOLUTION;
    }

    // https://drafts.csswg.org/css-values-4/#ch
    // The advance of the glyph that shaping uses for "0". In the cases where it is impossible or impractical to
    // determine the measure of the "0" glyph, it must be assumed to be 0.5em wide.
    metrics.advance_of_ascii_zero = nominal_glyph('0').map_or(pixel_size / 2.0, |glyph_id| {
        // SAFETY: See above.
        unsafe { harfbuzz::hb_font_get_glyph_h_advance(font, glyph_id) as f32 / TEXT_SHAPING_RESOLUTION }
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
    // SAFETY: Guaranteed by the caller.
    *metrics = unsafe { pixel_metrics(face, harfbuzz_font.cast(), pixel_size, is_system_font) };
}
