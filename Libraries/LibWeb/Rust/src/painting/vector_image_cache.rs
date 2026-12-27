/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records an SVG image's document was rendered as, which the document keeps for the sizes, scales and color
//! schemes the pages that draw it asked for, until what it shows changes. Any thread that records a page reaches them.

use crate::css::css_pixels::CssPixels;
use crate::dom::entry_node::EntryNode;
use crate::painting::host::FfiVectorImageRenderRequest;
use crate::painting::record::publish::VectorImagesAtNewSizes;
use crate::painting::vector_image_records::VectorImageRecords;
use crate::render_state::DocumentHost;
use crate::render_state::vector_image_fork::{ForkNeedsHost, VectorImageFork};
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

impl FfiVectorImageKey {
    /// The size of the viewport the document records in: it records in device pixels, at the raster scale.
    pub(crate) fn raster_viewport_size(&self) -> FloatSize {
        FloatSize {
            width: self.css_width.to_float() * self.raster_scale,
            height: self.css_height.to_float() * self.raster_scale,
        }
    }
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

    pub(crate) fn holds_scale_and_color_scheme(&self, raster_scale: f32, color_scheme: u8) -> bool {
        self.renderings.iter().any(|(rendered, _)| {
            rendered.raster_scale_bits == raster_scale.to_bits() && rendered.color_scheme == color_scheme
        })
    }

    /// Whether a rendering is for the raster scale and color scheme of `key`, and for another size.
    fn holds_another_size_than(&self, key: &VectorImageKey) -> bool {
        self.renderings.iter().any(|(rendered, _)| {
            rendered.raster_scale_bits == key.raster_scale_bits
                && rendered.color_scheme == key.color_scheme
                && rendered != key
        })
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
    beside_host: Mutex<RendersBesideHost>,
}

/// Whether the threads that record pages render the image themselves at sizes it has no rendering for.
#[derive(Default)]
enum RendersBesideHost {
    /// Not yet: most images are only ever drawn at one size, for which no fork is worth its memory.
    #[default]
    NotYet,
    With(Box<VectorImageFork>),
    /// Only the host renders the image.
    Never,
}

impl VectorImage {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            renderings: Mutex::default(),
            beside_host: Mutex::default(),
        })
    }

    pub(crate) fn renderings(&self) -> MutexGuard<'_, VectorImageCache> {
        self.renderings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The records the image has for `key`, which it is rendered as now, on the calling thread, where it was not rendered
    /// for the key before. Answers none where only the host renders it.
    pub(crate) fn rendering_beside_host(
        &self,
        key: &FfiVectorImageKey,
        at_new_sizes: VectorImagesAtNewSizes,
    ) -> Option<Arc<VectorImageRecords>> {
        let rendered_for = VectorImageKey::of(key);
        if let Some(rendering) = self.renderings().get(&rendered_for) {
            return Some(rendering);
        }
        if at_new_sizes == VectorImagesAtNewSizes::LeaveToHost {
            return None;
        }
        let mut beside_host = self.beside_host();
        let RendersBesideHost::With(fork) = &mut *beside_host else {
            return None;
        };
        if !fork.renders_for(key) {
            return None;
        }
        match fork.render(key) {
            Ok(rendering) => {
                self.renderings().keep(rendered_for, rendering.clone());
                Some(rendering)
            }
            Err(ForkNeedsHost::ForThisSize) => None,
            Err(ForkNeedsHost::ForEverySize) => {
                *beside_host = RendersBesideHost::Never;
                None
            }
        }
    }

    fn beside_host(&self) -> MutexGuard<'_, RendersBesideHost> {
        self.beside_host.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has only the host render the image from now on.
    fn leave_to_host(&self) {
        let replaced = std::mem::replace(&mut *self.beside_host(), RendersBesideHost::Never);
        drop(replaced);
    }

    /// Lets go of the fork, for a document that has not rendered in a while. The image gets another once it is drawn at a
    /// new size again.
    fn trim(&self) {
        let mut beside_host = self.beside_host();
        let fork = matches!(*beside_host, RendersBesideHost::With(_)).then(|| std::mem::take(&mut *beside_host));
        drop(beside_host);
        drop(fork);
    }

    /// Takes the fork `fork` makes for the renderings to come, now that the host renders the image for `key`, where the
    /// image was rendered at another size in the scale and color scheme of the key before, and no fork renders for them.
    /// An image that only changes scale would need another fork each time, and one drawn in two color schemes at once
    /// would have each take the place of the other, so a fork stays as long as the image has a rendering like its own.
    fn render_beside_host_from_now_on(&self, key: &FfiVectorImageKey, fork: impl FnOnce() -> Option<VectorImageFork>) {
        if !self.renderings().holds_another_size_than(&VectorImageKey::of(key)) {
            return;
        }
        let wants_fork = match &*self.beside_host() {
            RendersBesideHost::NotYet => true,
            RendersBesideHost::With(fork) => !fork.is_of_a_rendering_in(&self.renderings()),
            RendersBesideHost::Never => false,
        };
        if !wants_fork {
            return;
        }
        // NB: Making the fork waits for the render owner, which may wait for a recording that waits for the lock, so this
        //     does not hold it meanwhile. Only the host makes forks, so none comes in between.
        let fork = fork().map_or(RendersBesideHost::Never, |fork| RendersBesideHost::With(Box::new(fork)));
        let replaced = std::mem::replace(&mut *self.beside_host(), fork);
        drop(replaced);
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
    /// The records this SVG image's document was rendered as for `key`, if it keeps them. The host asks more than once
    /// for what it draws, and holds on to what it was answered last: a thread that records a page may keep renderings
    /// that drive this one out in between.
    pub(crate) fn vector_image(&self, key: &VectorImageKey) -> Option<Arc<VectorImageRecords>> {
        let held = self.held_vector_image(key);
        let vector_image = held.or_else(|| self.shown_vector_image().renderings().get(key))?;
        self.hold_vector_image(*key, vector_image.clone());
        Some(vector_image)
    }

    /// Lets go of what the document of an SVG image keeps to render it at new sizes, where it has not rendered in a while.
    pub(crate) fn trim_vector_image(&self) {
        if let Some(vector_image) = self.shown_vector_image_if_any() {
            vector_image.trim();
        }
    }

    fn keep_vector_image(&self, key: VectorImageKey, vector_image: Arc<VectorImageRecords>) {
        self.hold_vector_image(key, vector_image.clone());
        self.shown_vector_image().renderings().keep(key, vector_image);
    }
}

/// Whether the SVG image document of `host` keeps a rendering for `key`.
#[unsafe(no_mangle)]
pub extern "C" fn render_state_has_vector_image(host: &DocumentHost, key: &FfiVectorImageKey) -> bool {
    host.vector_image(&VectorImageKey::of(key)).is_some()
}

/// Has the SVG image document `document`, whose host is `host`, keep the recording it took in last as its rendering for
/// `key`. The threads that record pages render it at other sizes from the second size on, unless `only_host_renders` says
/// that a new size may change more of the document than its layout.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn render_state_keep_last_recording_as_vector_image(
    document: EntryNode<'_>,
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    key: &FfiVectorImageKey,
    only_host_renders: bool,
) {
    let (main_thread, document) = document.enter();
    let shown = host.shown_vector_image();
    shown.render_beside_host_from_now_on(key, || {
        if only_host_renders
            || crate::css::custom_property_registration::initial_values_read_the_viewport(document)
            || crate::css::style::scope_sheets::counter_styles_read_the_viewport(document)
        {
            return None;
        }
        let inputs = host.recording().published_inputs()?;
        VectorImageFork::new(&main_thread, host, read, key, inputs)
    });
    let vector_image =
        crate::painting::ffi::read_arena(host, read, key.raster_viewport_size(), |arena, viewport_size| {
            let recording = arena.paint_state().last_recording.clone()?;
            Some(VectorImageRecords::recorded(
                &recording.display_list(),
                &recording.resources,
                viewport_size,
            ))
        });
    host.keep_vector_image(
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
    // Only the host rasterizes the image into a frame.
    host.shown_vector_image().leave_to_host();
    host.keep_vector_image(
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
    fn a_fork_is_only_made_once_a_scale_has_two_sizes() {
        let key = |width, raster_scale| FfiVectorImageKey {
            css_width: CssPixels::from_integer(width),
            css_height: CssPixels::from_integer(10),
            raster_scale,
            color_scheme: 0,
        };
        let image = VectorImage::new();
        let makes_fork = |key: FfiVectorImageKey| {
            let mut made = false;
            image.render_beside_host_from_now_on(&key, || {
                // The render owner may wait for a thread that takes this lock meanwhile.
                assert!(image.beside_host.try_lock().is_ok());
                made = true;
                None
            });
            image
                .renderings()
                .keep(VectorImageKey::of(&key), VectorImageRecords::empty());
            made
        };
        assert!(!makes_fork(key(10, 1.0)));
        assert!(!makes_fork(key(10, 1.5)));
        assert!(!makes_fork(key(10, 2.0)));
        assert!(makes_fork(key(20, 2.0)));
        assert!(matches!(*image.beside_host(), RendersBesideHost::Never));
        assert!(!makes_fork(key(30, 2.0)));
    }

    #[test]
    fn svg_cache_keeps_newest_renderings_up_to_either_limit() {
        let budget = RENDERING_BYTE_BUDGET;
        assert_eq!(renderings_to_keep(std::iter::repeat(1)), KEPT_RENDERINGS);
        assert_eq!(renderings_to_keep([budget / 2, budget / 2, 1].into_iter()), 2);
        assert_eq!(renderings_to_keep([1, budget, 1].into_iter()), 2);
        assert_eq!(renderings_to_keep([budget + 1, 1].into_iter()), 1);
    }
}
