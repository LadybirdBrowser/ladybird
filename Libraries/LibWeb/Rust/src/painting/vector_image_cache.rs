/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records an SVG image's document was rendered as, which the document keeps for the sizes, scales and color
//! schemes the pages that draw it asked for, until what it shows changes. Any thread that records a page reaches them.

use crate::css::css_pixels::CssPixels;
use crate::painting::host::FfiVectorImageRenderRequest;
use crate::painting::vector_image_records::VectorImageRecords;
use crate::render_state::DocumentHost;
use libgfx_rust::FloatSize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What an SVG image is rendered for, as C++ names it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiVectorImageKey {
    pub css_width: CssPixels,
    pub css_height: CssPixels,
    pub raster_scale: f32,
    pub color_scheme: u8,
}

/// What an SVG image is rendered for: two renderings for one key show the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct VectorImageKey {
    css_width_raw: i32,
    css_height_raw: i32,
    raster_scale_bits: u32,
    color_scheme: u8,
}

impl VectorImageKey {
    pub(crate) fn of_request(request: &FfiVectorImageRenderRequest) -> Self {
        Self::of(&FfiVectorImageKey {
            css_width: request.css_width,
            css_height: request.css_height,
            raster_scale: request.raster_scale,
            color_scheme: request.color_scheme,
        })
    }

    pub(crate) fn of(key: &FfiVectorImageKey) -> Self {
        Self {
            css_width_raw: key.css_width.raw_value(),
            css_height_raw: key.css_height.raw_value(),
            raster_scale_bits: key.raster_scale.to_bits(),
            color_scheme: key.color_scheme,
        }
    }
}

/// How many renderings an SVG image's document keeps: the oldest goes first.
const KEPT_RENDERINGS: usize = 10;

// Keep the newest rendering even if it exceeds the budget on its own.
const RENDERING_BYTE_BUDGET: usize = 8 * 1024 * 1024;

fn renderings_to_keep(newest_first: impl Iterator<Item = usize>) -> usize {
    let mut remaining = RENDERING_BYTE_BUDGET;
    let mut kept = 0;
    for bytes in newest_first.take(KEPT_RENDERINGS) {
        kept += 1;
        if bytes >= remaining {
            break;
        }
        remaining -= bytes;
    }
    kept
}

/// The renderings of an SVG image's document, oldest first.
#[derive(Default)]
pub(crate) struct VectorImageCache {
    renderings: Vec<(VectorImageKey, Arc<VectorImageRecords>)>,
}

impl VectorImageCache {
    pub(crate) fn get(&self, key: &VectorImageKey) -> Option<Arc<VectorImageRecords>> {
        self.renderings
            .iter()
            .find_map(|(rendered_key, vector_image)| (rendered_key == key).then(|| vector_image.clone()))
    }

    fn keep(&mut self, key: VectorImageKey, vector_image: Arc<VectorImageRecords>) {
        self.renderings.retain(|(rendered_key, _)| *rendered_key != key);
        self.renderings.push((key, vector_image));
        let kept = renderings_to_keep(
            self.renderings
                .iter()
                .rev()
                .map(|(_, rendering)| rendering.records.len()),
        );
        self.renderings.drain(..self.renderings.len() - kept);
    }
}

/// What an SVG image shows until it draws itself differently, which gives the image another one. The boxes that draw the
/// image name it, so that a thread that records them finds the renderings without the image's document.
///
/// Each is equal to itself alone. What compares one holds it, so its address names no other meanwhile.
pub(crate) struct VectorImage {
    renderings: Mutex<VectorImageCache>,
}

impl VectorImage {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            renderings: Mutex::default(),
        })
    }

    pub(crate) fn renderings(&self) -> MutexGuard<'_, VectorImageCache> {
        self.renderings.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PartialEq for VectorImage {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for VectorImage {}

impl std::hash::Hash for VectorImage {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::ptr::from_ref(self).hash(state);
    }
}

impl std::fmt::Debug for VectorImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("VectorImage")
            .field(&std::ptr::from_ref(self))
            .finish()
    }
}

impl DocumentHost {
    /// The records this SVG image's document was rendered as for `key`, if it keeps them.
    pub(crate) fn vector_image(&self, key: &VectorImageKey) -> Option<Arc<VectorImageRecords>> {
        self.shown_vector_image().renderings().get(key)
    }
}

/// Whether the SVG image document of `host` keeps a rendering for `key`.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_has_vector_image(host: &DocumentHost, key: &FfiVectorImageKey) -> bool {
    host.vector_image(&VectorImageKey::of(key)).is_some()
}

/// Has the SVG image document of `host` keep the recording it took in last as its rendering for `key`.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_keep_last_recording_as_vector_image(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    key: &FfiVectorImageKey,
) {
    // The document records in device pixels, at the raster scale.
    let viewport_size = FloatSize {
        width: key.css_width.to_float() * key.raster_scale,
        height: key.css_height.to_float() * key.raster_scale,
    };
    let vector_image = crate::painting::ffi::read_arena(host, read, viewport_size, |arena, viewport_size| {
        let recording = arena.paint_state().last_recording.clone()?;
        Some(VectorImageRecords::recorded(
            &recording.display_list(),
            &recording.resources,
            viewport_size,
        ))
    });
    host.shown_vector_image().renderings().keep(
        VectorImageKey::of(key),
        vector_image.unwrap_or_else(VectorImageRecords::empty),
    );
}

/// Has the SVG image document of `host` keep `image_frame`, a `Gfx::DecodedImageFrame` of `size` that it was rasterized
/// into, as its rendering for `key`: the rendering of a document whose boxes are painted through visual contexts,
/// which the tapes of the pages that draw the image cannot take in.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, and `image_frame` must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_keep_image_frame_as_vector_image(
    host: &DocumentHost,
    key: &FfiVectorImageKey,
    image_frame: *const std::ffi::c_void,
    size: libgfx_rust::IntSize,
) {
    // SAFETY: The caller keeps the frame live for the call.
    let frame = unsafe { libgfx_rust::image_frame::ImageFrameHandle::retain(image_frame) };
    host.shown_vector_image().renderings().keep(
        VectorImageKey::of(key),
        VectorImageRecords::drawing_image_frame(frame, size),
    );
}

/// Sets whether force dark inverts, as a whole, the rendering the SVG image document of `host` keeps for `key`.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_set_vector_image_force_dark(
    host: &DocumentHost,
    key: &FfiVectorImageKey,
    force_dark: bool,
) {
    if let Some(vector_image) = host.vector_image(&VectorImageKey::of(key)) {
        vector_image
            .force_dark
            .store(force_dark, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Has the SVG image document of `host` forget its renderings: what it shows changed.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_forget_vector_images(host: &DocumentHost) {
    host.forget_shown_vector_image();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_cache_keeps_newest_renderings_up_to_either_limit() {
        let budget = RENDERING_BYTE_BUDGET;
        assert_eq!(renderings_to_keep(std::iter::repeat(1)), KEPT_RENDERINGS);
        assert_eq!(renderings_to_keep([budget / 2, budget / 2, 1].into_iter()), 2);
        assert_eq!(renderings_to_keep([1, budget, 1].into_iter()), 2);
        assert_eq!(renderings_to_keep([budget + 1, 1].into_iter()), 1);
    }
}
