/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a display list draws besides its tape: fonts, images and the SVG images its commands name, which the list
//! holds for as long as anything holds the list. The compositor is sent a description of the fonts ahead of the list,
//! has the images registered with it for as long as anything holds them, and gets the records of the SVG images
//! in the list's tape.

use crate::painting::display_list::chunks::Chunk;
use crate::painting::display_list::summary::{DisplayListSummary, summarize};
use crate::painting::drawn_image::DrawnImage;
use crate::painting::vector_image_records::VectorImageRecords;
use libgfx_rust::font::FontHandle;
use std::collections::HashMap;
use std::sync::Arc;

/// The resources a display list draws, each under the id its commands name it by.
#[derive(Clone, Default)]
pub(crate) struct DisplayListResources {
    pub(crate) fonts: HashMap<u64, FontHandle>,
    pub(crate) images: HashMap<u64, DrawnImage>,
    pub(crate) vector_images: HashMap<u64, Arc<VectorImageRecords>>,
}

impl DisplayListResources {
    /// Takes the fonts and the images `other` holds that this does not.
    pub(crate) fn include_fonts_and_images(&mut self, other: &Self) {
        for (id, font) in &other.fonts {
            self.fonts.entry(*id).or_insert_with(|| font.clone());
        }
        for (id, image) in &other.images {
            self.images.entry(*id).or_insert_with(|| image.clone());
        }
    }

    /// These and what the records of their SVG images draw: everything the compositor needs to replay a list that
    /// draws these.
    pub(crate) fn with_vector_image_resources(&self) -> Self {
        let mut closure = self.clone();
        for vector_image in self.vector_images.values() {
            closure.include_fonts_and_images(&vector_image.resources);
        }
        closure
    }

    /// Takes what `source` holds of what `summary` names and this lacks: what a recording copied from the one it read
    /// paint commands from draws.
    pub(crate) fn complete_from(&mut self, summary: &DisplayListSummary, source: &Self) {
        for id in &summary.font_ids {
            if let Some(font) = source.fonts.get(id) {
                self.fonts.entry(*id).or_insert_with(|| font.clone());
            }
        }
        for id in &summary.image_frame_ids {
            if let Some(image) = source.images.get(id) {
                self.images.entry(*id).or_insert_with(|| image.clone());
            }
        }
        for id in &summary.vector_image_ids {
            if let Some(vector_image) = source.vector_images.get(id) {
                self.vector_images.entry(*id).or_insert_with(|| vector_image.clone());
            }
        }
    }
}

/// The ids of the resources the commands of `chunk` name.
pub(crate) fn summary_of(chunk: &Chunk) -> DisplayListSummary {
    summarize(&chunk.records, &chunk.runs)
}
