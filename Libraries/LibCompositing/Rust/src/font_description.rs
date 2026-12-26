/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How the fonts that WebContent draws with go to the compositor.

use crate::display_list::commands::FontResourceId;
use libgfx_rust::Color;
use libgfx_rust::font::{
    FfiFontMetricsOverrides, FfiFontPaletteOverride, FfiFontRequest, FfiFontSynthesis, FfiVariationAxis, FontHandle,
};
use libgfx_rust::typeface::Typeface;
use libipc_rust::wire::{Decode, Encode};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct VariationAxis {
    pub tag: u32,
    pub value: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct PaletteOverride {
    pub index: u16,
    pub color: Color,
}

/// What the compositor makes the same font from, of a typeface that it was sent before. Text is shaped by the time that
/// it draws, so it needs no more than what changes the glyphs.
#[derive(Debug, PartialEq, Encode, Decode)]
pub struct FontDescription {
    pub id: FontResourceId,
    pub typeface_id: u64,
    pub point_size: f32,
    pub is_invisible: bool,
    /// Sorted by tag.
    pub variations: Vec<VariationAxis>,
    pub is_bold: bool,
    pub oblique_angle: f32,
    /// The metrics in place of those of the face, as fractions of the size. NaN leaves a metric as it is.
    pub ascent_override: f32,
    pub descent_override: f32,
    pub line_gap_override: f32,
    pub palette_index: u16,
    pub palette_overrides: Vec<PaletteOverride>,
}

impl FontDescription {
    pub fn of(font: &FontHandle) -> Self {
        let facts = font.facts();
        let request = &facts.request;
        let overrides = request.metrics_overrides;
        Self {
            id: FontResourceId(facts.id.0),
            typeface_id: font.typeface().facts().id.0,
            point_size: request.point_size,
            is_invisible: request.is_invisible,
            variations: request
                .variations
                .as_slice()
                .iter()
                .map(|axis| VariationAxis {
                    tag: u32::from_be_bytes(axis.tag),
                    value: axis.value,
                })
                .collect(),
            is_bold: request.synthesis.bold,
            oblique_angle: request.synthesis.oblique_angle,
            ascent_override: overrides.ascent,
            descent_override: overrides.descent,
            line_gap_override: overrides.line_gap,
            palette_index: request.palette_index,
            palette_overrides: request
                .palette_overrides
                .as_slice()
                .iter()
                .map(|palette_override| PaletteOverride {
                    index: palette_override.index,
                    color: Color(palette_override.color),
                })
                .collect(),
        }
    }

    /// The font of the typeface, unless there can be none like it.
    pub fn font(&self, typeface: &Arc<Typeface>) -> Option<FontHandle> {
        let is_valid = self.oblique_angle.is_finite()
            && self.oblique_angle.abs() <= 90.0
            && [self.ascent_override, self.descent_override, self.line_gap_override]
                .iter()
                .all(|metric| metric.is_nan() || (metric.is_finite() && *metric >= 0.0))
            && self.variations.is_sorted_by(|first, second| first.tag < second.tag)
            // A palette has at most 65535 entries.
            && self.palette_overrides.len() <= usize::from(u16::MAX);
        if !is_valid {
            return None;
        }
        let variations: Vec<FfiVariationAxis> = self
            .variations
            .iter()
            .map(|axis| FfiVariationAxis {
                tag: axis.tag.to_be_bytes(),
                value: axis.value,
            })
            .collect();
        let palette_overrides: Vec<FfiFontPaletteOverride> = self
            .palette_overrides
            .iter()
            .map(|palette_override| FfiFontPaletteOverride {
                index: palette_override.index,
                color: palette_override.color.0,
            })
            .collect();
        Some(typeface.font_for(&FfiFontRequest {
            point_size: self.point_size,
            is_invisible: self.is_invisible,
            palette_index: self.palette_index,
            synthesis: FfiFontSynthesis {
                bold: self.is_bold,
                oblique_angle: self.oblique_angle,
                ..Default::default()
            },
            metrics_overrides: FfiFontMetricsOverrides {
                ascent: self.ascent_override,
                descent: self.descent_override,
                line_gap: self.line_gap_override,
            },
            variations: ak::Span::new(&variations),
            features: ak::Span::default(),
            palette_overrides: ak::Span::new(&palette_overrides),
        }))
    }
}
