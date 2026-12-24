/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgfx_rust::image_frame::ImageFrameHandle;
use std::ffi::c_void;

/// An image that display lists draw, under the id their commands name it by.
#[derive(Clone, Debug)]
pub(crate) struct DrawnImage {
    frame: ImageFrameHandle,
    /// The size of the image in its own pixels, which commands name parts of it in. The frame may hold a reduction.
    natural_size: (i32, i32),
}

/// Mirrors `Web::Compositor::FfiDrawnImage`.
#[repr(C)]
pub(crate) struct FfiDrawnImage {
    frame: *const c_void,
    natural_width: i32,
    natural_height: i32,
}

impl DrawnImage {
    pub(crate) fn new(frame: ImageFrameHandle, natural_size: (i32, i32)) -> Self {
        Self { frame, natural_size }
    }

    /// An image whose own pixels are those of `frame`.
    pub(crate) fn of_frame(frame: ImageFrameHandle) -> Self {
        let natural_size = (frame.width(), frame.height());
        Self::new(frame, natural_size)
    }

    pub(crate) fn id(&self) -> u64 {
        self.frame.id()
    }

    pub(crate) fn frame(&self) -> &ImageFrameHandle {
        &self.frame
    }

    /// The image as C++ reads it, for as long as this lives.
    pub(crate) fn to_ffi(&self) -> FfiDrawnImage {
        FfiDrawnImage {
            frame: self.frame.as_raw(),
            natural_width: self.natural_size.0,
            natural_height: self.natural_size.1,
        }
    }
}
