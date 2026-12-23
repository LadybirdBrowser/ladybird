/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::painting::host::{FfiImageContent, FfiImageContentKind};
use libgfx_rust::image_frame::ImageFrameHandle;
use std::num::NonZeroU64;
use std::sync::Arc;

/// A raster image as a box paints it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RasterImage {
    /// The size of the image in its own pixels, of which the frame may hold a reduction.
    pub(crate) natural_size: (i32, i32),
    /// The id by which a recording reports how large it draws the image, or none for an image that is only decoded at
    /// its full size.
    pub(crate) image_id: Option<NonZeroU64>,
    /// The pixels to paint the image with, or none while it has none.
    pub(crate) frame: Option<ImageFrameHandle>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImageContent {
    #[default]
    None,
    Raster(Arc<RasterImage>),
    Vector {
        content_identity: u64,
        has_active_view_box: bool,
    },
}

impl ImageContent {
    /// # Safety
    ///
    /// `content.frame` must be null or point to a live `Gfx::DecodedImageFrame`.
    pub(crate) unsafe fn from_ffi(content: &FfiImageContent) -> Self {
        match content.kind {
            FfiImageContentKind::None => Self::None,
            FfiImageContentKind::Raster => Self::Raster(Arc::new(RasterImage {
                natural_size: (content.raster_natural_width, content.raster_natural_height),
                image_id: NonZeroU64::new(content.raster_image_id),
                // SAFETY: Guaranteed by the caller.
                frame: (!content.frame.is_null()).then(|| unsafe { ImageFrameHandle::retain(content.frame) }),
            })),
            FfiImageContentKind::Vector => Self::Vector {
                content_identity: content.vector_content_identity,
                has_active_view_box: content.vector_has_active_view_box,
            },
        }
    }
}
