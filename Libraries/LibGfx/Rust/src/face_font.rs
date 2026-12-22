/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The font that a request for text makes of a face it selects, which the face may still have to load.

use crate::font::{
    FfiFontMetricsOverrides, FfiFontPaletteOverride, FfiFontRequest, FfiFontSynthesis, FfiShapeFeature,
    FfiVariationAxis, FontHandle,
};
use crate::harfbuzz::{COLOR_PALETTE_USABLE_WITH_DARK_BACKGROUND, COLOR_PALETTE_USABLE_WITH_LIGHT_BACKGROUND};
use crate::typeface::{FontSynthesisRequest, Typeface};
use ak::Span;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Which of the palettes of its CPAL table a font is drawn with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BasePalette {
    #[default]
    Normal,
    Light,
    Dark,
    Index(u16),
}

impl BasePalette {
    fn index_in(self, typeface: &Typeface) -> u16 {
        let face = typeface.face();
        match self {
            Self::Normal => None,
            // light: Some fonts mark palettes as usable with light backgrounds. This keyword uses the first such palette.
            //        If no palettes are marked, it behaves as normal.
            Self::Light => face.first_color_palette_with(COLOR_PALETTE_USABLE_WITH_LIGHT_BACKGROUND),
            // dark: Likewise, for dark backgrounds.
            Self::Dark => face.first_color_palette_with(COLOR_PALETTE_USABLE_WITH_DARK_BACKGROUND),
            // https://drafts.csswg.org/css-fonts-4/#descdef-font-palette-values-base-palette
            // If the font does not have a palette at the index, the base palette is the font's default palette.
            Self::Index(index) => Some(index).filter(|&index| u32::from(index) < face.color_palette_count()),
        }
        .unwrap_or(0)
    }
}

/// The palette a font-palette value asks color fonts to be drawn with: which of a font's CPAL palettes, and the colors
/// that replace some of its entries.
/// https://drafts.csswg.org/css-fonts-4/#font-palette-prop
#[derive(Clone, Debug, Default)]
pub struct RequestedPalette {
    pub base: BasePalette,
    pub overrides: Arc<[FfiFontPaletteOverride]>,
}

/// What a font is made with, whatever typeface it is made of.
#[derive(Clone, Debug)]
pub struct FaceFontRequest {
    pub point_size: f32,
    /// Sorted by tag.
    pub variations: Vec<FfiVariationAxis>,
    pub features: Vec<FfiShapeFeature>,
    pub synthesis: FontSynthesisRequest,
    /// Whether the font is drawn bolder than its typeface, where an @font-face rule decides that.
    pub synthesizes_bold: Option<bool>,
    /// Whether an @font-face rule claims that the face is slanted, which leaves nothing to synthesize.
    pub claims_slant: bool,
    pub metrics_overrides: FfiFontMetricsOverrides,
    pub palette: RequestedPalette,
}

impl FaceFontRequest {
    pub fn font(&self, typeface: &Arc<Typeface>) -> FontHandle {
        let synthesis = typeface.synthesis_for(&self.synthesis, &self.variations);
        FontHandle::new(typeface.font(&FfiFontRequest {
            palette_index: self.palette.base.index_in(typeface),
            synthesis: FfiFontSynthesis {
                bold: self.synthesizes_bold.unwrap_or(synthesis.bold),
                oblique_angle: if self.claims_slant {
                    0.0
                } else {
                    synthesis.oblique_angle
                },
                ..synthesis
            },
            metrics_overrides: self.metrics_overrides,
            variations: Span::new(&self.variations),
            features: Span::new(&self.features),
            palette_overrides: Span::new(&self.palette.overrides),
            ..FfiFontRequest::at_size(self.point_size)
        }))
    }
}

/// The typeface a face renders with, which the face publishes on the document thread as it loads or its font-display
/// period fails, and which a cascade with the face pending reads on whichever thread it is laid out: the face itself is
/// the document thread's alone.
#[derive(Clone, Default)]
pub struct RenderingTypeface(Arc<Mutex<Option<Arc<Typeface>>>>);

impl RenderingTypeface {
    fn get(&self) -> Option<Arc<Typeface>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set(&self, typeface: Option<Arc<Typeface>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = typeface;
    }
}

/// The font of a face that waited on its load as its cascade was made. The font is made once the face has loaded.
pub(crate) struct PendingFaceFont {
    request: FaceFontRequest,
    typeface: RenderingTypeface,
    font: OnceLock<FontHandle>,
}

impl PendingFaceFont {
    pub(crate) fn new(request: FaceFontRequest, typeface: RenderingTypeface) -> Self {
        Self {
            request,
            typeface,
            font: OnceLock::new(),
        }
    }

    pub(crate) fn font(&self) -> Option<&FontHandle> {
        if let Some(font) = self.font.get() {
            return Some(font);
        }
        let typeface = self.typeface.get()?;
        Some(self.font.get_or_init(|| self.request.font(&typeface)))
    }
}
