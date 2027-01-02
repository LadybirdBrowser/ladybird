/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::svg_formatting_context::FfiSvgViewBox;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::vector_image_cache::VectorImage;
use crate::painting::view_transition_image::ViewTransitionImage;
use libgfx_rust::FloatSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ImageContent {
    #[default]
    None,
    Raster(DrawnImage),
    /// The captured image of an element, which a view transition pseudo-element shows.
    Captured(Arc<ViewTransitionImage>),
    Vector {
        image: Arc<VectorImage>,
        has_active_view_box: bool,
        /// The size of the active view box, or empty where there is none.
        view_box_size: FloatSize,
    },
}

impl ImageContent {
    /// The SVG image `image`, whose root element has the active view box `view_box`.
    pub(crate) fn of_vector_image(image: Arc<VectorImage>, view_box: Option<FfiSvgViewBox>) -> Self {
        let view_box_size = view_box.map_or_else(FloatSize::default, |view_box| FloatSize {
            width: view_box.width as f32,
            height: view_box.height as f32,
        });
        Self::Vector {
            image,
            has_active_view_box: view_box.is_some(),
            view_box_size,
        }
    }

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
