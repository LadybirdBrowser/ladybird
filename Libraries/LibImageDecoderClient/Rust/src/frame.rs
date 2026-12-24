/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A decoded frame on its way to another process, which maps the pixels: `Gfx::DecodedImageFrame`, whose codec in C++ is in
//! LibGfx/DecodedImageFrame.cpp.

use crate::image::{ColorSpace, GainMapMetadata, IntSize};
use libipc_rust::wire::{Decode, Encode, File};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct DecodedImageFrame {
    pub pixels: FramePixels,
    pub gain_map: Option<FrameGainMap>,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct FrameGainMap {
    pub metadata: GainMapMetadata,
    pub image: FramePixels,
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub struct FramePixels {
    pub memory: FrameMemory,
    pub size: IntSize,
    /// The number of a `Gfx::BitmapFormat`, which C++ checks along with the rest once it maps the pixels.
    pub format: u32,
    /// The number of a `Gfx::AlphaType`.
    pub alpha_type: u32,
    pub color_space: ColorSpace,
}

/// What holds the pixels, which clones share.
#[derive(Clone, Debug, Encode, Decode)]
pub enum FrameMemory {
    SharedMemory {
        file: Arc<File>,
        offset_of_pixels: u64,
    },
    #[cfg(target_vendor = "apple")]
    /// The right to look up the surface.
    IoSurface(Arc<libipc_rust::mach::MachPort>),
}

impl PartialEq for FrameMemory {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::SharedMemory { file, .. }, Self::SharedMemory { file: other, .. }) => Arc::ptr_eq(file, other),
            #[cfg(target_vendor = "apple")]
            (Self::IoSurface(surface), Self::IoSurface(other)) => Arc::ptr_eq(surface, other),
            #[cfg(target_vendor = "apple")]
            _ => false,
        }
    }
}
