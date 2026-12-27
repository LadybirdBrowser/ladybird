/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;

use crate::painting::display_list::commands::{DisplayListResourceId, ImageFrameResourceId};
use crate::painting::drawn_image::DrawnImage;
use crate::painting::record::vector_images::{VECTOR_IMAGE_PLACEHOLDER_TAG, VectorImageRenderRequest};
use libgfx_rust::font::{FontHandle, FontId};

#[derive(Default)]
pub(crate) struct RecordingResourceManifest {
    pub(crate) fonts: HashMap<FontId, FontHandle>,
    pub(crate) images: HashMap<u64, DrawnImage>,
    pub(crate) vector_image_render_requests: Vec<VectorImageRenderRequest>,
    vector_image_request_indices: HashMap<VectorImageRenderRequest, u32>,
}

impl RecordingResourceManifest {
    pub(crate) fn note_font(&mut self, font: &FontHandle) -> u64 {
        self.fonts.entry(font.id()).or_insert_with(|| font.clone());
        font.id().0
    }

    pub(crate) fn note_image(&mut self, image: &DrawnImage) -> ImageFrameResourceId {
        let id = image.id();
        self.images.entry(id).or_insert_with(|| image.clone());
        ImageFrameResourceId(id)
    }

    pub(crate) fn vector_image_placeholder(&mut self, request: VectorImageRenderRequest) -> DisplayListResourceId {
        let next_index = self.vector_image_render_requests.len() as u32;
        let index = *self
            .vector_image_request_indices
            .entry(request)
            .or_insert_with_key(|request| {
                self.vector_image_render_requests.push(request.clone());
                next_index
            });
        DisplayListResourceId(VECTOR_IMAGE_PLACEHOLDER_TAG | u64::from(index))
    }
}
