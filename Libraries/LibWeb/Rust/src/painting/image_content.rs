/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::drawn_image::DrawnImage;
use crate::painting::vector_image_cache::VectorImage;
use crate::painting::view_transition_image::ViewTransitionImage;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImageContent {
    #[default]
    None,
    Raster(DrawnImage),
    /// The captured image of an element, which a view transition pseudo-element shows.
    Captured(Arc<ViewTransitionImage>),
    Vector {
        image: Arc<VectorImage>,
        has_active_view_box: bool,
    },
}

impl ImageContent {
    /// A raster image that is drawn with `frame`, or nothing where that is null.
    ///
    /// # Safety
    ///
    /// `frame` must be null or point to a live `Gfx::DecodedImageFrame`.
    pub(crate) unsafe fn of_frame(frame: *const c_void) -> Self {
        if frame.is_null() {
            return Self::None;
        }
        // SAFETY: Guaranteed by the caller.
        Self::Raster(DrawnImage::Frame(unsafe { ImageFrameHandle::retain(frame) }))
    }
}
