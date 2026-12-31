/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_pixels::{CssPixelSize, CssPixels};
use crate::layout::svg_formatting_context::FfiSvgViewBox;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::vector_image_cache::VectorImage;
use crate::painting::view_transition_image::ViewTransitionImage;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;
use std::sync::Arc;

const LONGER_SIDE_OF_VIEW_BOX_PROPORTIONS: f64 = 16384.0;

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
        /// The proportions of the active view box, with a longer side of `LONGER_SIDE_OF_VIEW_BOX_PROPORTIONS`, or
        /// empty where there is none or it is empty.
        view_box_proportions: CssPixelSize,
    },
}

impl ImageContent {
    /// The SVG image `image`, whose root element has the active view box `view_box`.
    pub(crate) fn of_vector_image(image: Arc<VectorImage>, view_box: Option<FfiSvgViewBox>) -> Self {
        let (width, height) = view_box.map_or((0.0, 0.0), |view_box| (view_box.width, view_box.height));
        let view_box_proportions = if width > 0.0 && height > 0.0 {
            let scale = LONGER_SIDE_OF_VIEW_BOX_PROPORTIONS / width.max(height);
            CssPixelSize::new(
                CssPixels::nearest_value_for(width * scale),
                CssPixels::nearest_value_for(height * scale),
            )
        } else {
            CssPixelSize::default()
        };
        Self::Vector {
            image,
            has_active_view_box: view_box.is_some(),
            view_box_proportions,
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
