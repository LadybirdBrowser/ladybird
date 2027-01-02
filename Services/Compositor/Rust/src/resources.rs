/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The typefaces and the image frames that clients register, and the fonts and the image frames that each context
//! draws.

use crate::host::WebContentClientId;
use libcompositing_rust::display_list::canvas_2d::Canvas2DTapeSummary;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::font_description::FontDescription;
use libcompositing_rust::force_dark::ImageVerdict;
use libgfx_rust::IntSize;
use libgfx_rust::font::{FontFacts, FontHandle};
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::typeface::Typeface;
use libipc_rust::Misbehavior;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// An image frame that a client registered. Whatever draws it holds it, so it outlasts its registration for as long as
/// it is drawn.
pub struct RegisteredImageFrame {
    /// The size of the image in its own pixels, which display lists name parts of it in. The frame may hold a
    /// reduction.
    natural_size: IntSize,
    /// None for a still image that has no pixels at the time.
    frame: RefCell<Option<ImageFrameHandle>>,
    /// A stamp for the pixels that replaced those the image was registered with, if any did. No two replacements share
    /// a stamp, so an equal stamp always means the same pixels.
    pixel_generation: Cell<Option<u64>>,
    /// Stays as it was first worked out, so that it does not flip between the frames of one image.
    force_dark_verdict: OnceCell<ImageVerdict>,
}

impl RegisteredImageFrame {
    fn force_dark_verdict(&self) -> Option<ImageVerdict> {
        let frame = self.frame.borrow();
        let frame = frame.as_ref()?;
        Some(*self.force_dark_verdict.get_or_init(|| ImageVerdict::of(frame)))
    }
}

/// The fonts and the image frames that a painting draws, each under the id that its commands name it by. The painters
/// of C++ look them up, for which a pointer to this is a `Compositor::DrawnResources`.
#[derive(Default)]
pub struct DrawnResources {
    fonts: RefCell<HashMap<u64, FontHandle>>,
    image_frames: RefCell<HashMap<u64, Rc<RegisteredImageFrame>>>,
}

impl DrawnResources {
    /// The image frame, unless it has no pixels at the time.
    pub fn image_frame(&self, id: u64) -> Option<ImageFrameHandle> {
        self.image_frames.borrow().get(&id)?.frame.borrow().clone()
    }

    pub fn image_has_original_pixels(&self, id: u64) -> bool {
        self.image_frames
            .borrow()
            .get(&id)
            .is_some_and(|image| image.pixel_generation.get().is_none() && image.frame.borrow().is_some())
    }

    pub fn holds_fonts(&self, ids: &[u64]) -> bool {
        let fonts = self.fonts.borrow();
        ids.iter().all(|id| fonts.contains_key(id))
    }

    /// Lets go of the fonts under other ids, and answers those ids.
    pub fn retain_only_fonts(&self, ids: &[u64]) -> Vec<u64> {
        retain_only(&self.fonts, ids)
    }

    /// As above, for the image frames.
    pub fn retain_only_image_frames(&self, ids: &[u64]) -> Vec<u64> {
        retain_only(&self.image_frames, ids)
    }

    fn holds_image_frame(&self, image_frame: &Rc<RegisteredImageFrame>, id: u64) -> bool {
        self.image_frames
            .borrow()
            .get(&id)
            .is_some_and(|held| Rc::ptr_eq(held, image_frame))
    }
}

/// Lets go of what is under other ids, and answers those ids.
fn retain_only<T>(values: &RefCell<HashMap<u64, T>>, ids: &[u64]) -> Vec<u64> {
    let retained: HashSet<u64> = ids.iter().copied().collect();
    let removed: Vec<(u64, T)> = values.borrow_mut().extract_if(|id, _| !retained.contains(id)).collect();
    removed.into_iter().map(|(id, _)| id).collect()
}

/// What an image frame that a context draws has besides the pixels that it was registered with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageFrameContent {
    pub id: u64,
    pub pixel_generation: u64,
    /// How many times brighter than SDR white the image gets with its gain map on a display with room for it. At most
    /// 1 for an image without a gain map.
    pub gain_map_headroom: f32,
}

#[derive(Clone, Default)]
pub struct ContextResources {
    pub page: Rc<DrawnResources>,
    pub overlays: Rc<DrawnResources>,
}

#[derive(Default)]
struct ClientResources {
    typefaces: HashMap<u64, Arc<Typeface>>,
    image_frames: HashMap<u64, Rc<RegisteredImageFrame>>,
    /// The fonts that the canvas 2D stream that came last draws.
    canvas_2d_fonts: DrawnResources,
}

#[derive(Default)]
pub struct Resources {
    clients: RefCell<HashMap<WebContentClientId, ClientResources>>,
    contexts: RefCell<HashMap<CompositorContextId, ContextResources>>,
    last_pixel_generation: Cell<u64>,
}

impl Resources {
    pub fn add_context(&self, context_id: CompositorContextId) -> ContextResources {
        self.contexts.borrow_mut().entry(context_id).or_default().clone()
    }

    pub fn forget_context(&self, context_id: CompositorContextId) {
        self.contexts.borrow_mut().remove(&context_id);
    }

    pub fn forget_client(&self, client: WebContentClientId) {
        self.clients.borrow_mut().remove(&client);
    }

    pub fn page_of(&self, context_id: CompositorContextId) -> Rc<DrawnResources> {
        self.contexts.borrow()[&context_id].page.clone()
    }

    /// Has the overlays of the context hold the font. Answers false for a context that is gone.
    pub fn add_overlay_font(&self, context_id: CompositorContextId, font: FontHandle) -> bool {
        let contexts = self.contexts.borrow();
        let Some(context) = contexts.get(&context_id) else {
            return false;
        };
        context.overlays.fonts.borrow_mut().insert(font.id().0, font);
        true
    }

    /// Answers false where the id names another typeface.
    pub fn register_typeface(&self, client: WebContentClientId, id: u64, typeface: Arc<Typeface>) -> bool {
        let mut clients = self.clients.borrow_mut();
        let typefaces = &mut clients.entry(client).or_default().typefaces;
        typefaces.insert(id, typeface).is_none()
    }

    pub fn unregister_typeface(&self, client: WebContentClientId, id: u64) {
        if let Some(resources) = self.clients.borrow_mut().get_mut(&client) {
            resources.typefaces.remove(&id);
        }
    }

    /// Has `drawn` hold the fonts described. A font is described by typefaces that the client registered before.
    pub fn take_described_fonts(
        &self,
        drawn: &DrawnResources,
        client: WebContentClientId,
        descriptions: &[FontDescription],
    ) -> Result<(), Misbehavior> {
        let clients = self.clients.borrow();
        let typefaces = clients.get(&client).map(|resources| &resources.typefaces);
        let mut fonts = drawn.fonts.borrow_mut();
        for description in descriptions {
            // NB: The id of a font names no other one. Keep the font whose typeface the glyph caches of Skia were made
            // for.
            if let Entry::Vacant(entry) = fonts.entry(description.id.0) {
                let typeface = typefaces.and_then(|typefaces| typefaces.get(&description.typeface_id));
                let font = typeface.and_then(|typeface| description.font(typeface));
                entry.insert(font.ok_or(Misbehavior(
                    "WebContent described a font that no typeface it registered can give",
                ))?);
            }
        }
        Ok(())
    }

    /// Takes the place of an image frame that is registered under the id.
    pub fn register_image_frame(
        &self,
        client: WebContentClientId,
        id: u64,
        natural_size: IntSize,
        frame: Option<ImageFrameHandle>,
    ) {
        let image_frame = Rc::new(RegisteredImageFrame {
            natural_size,
            frame: RefCell::new(frame),
            pixel_generation: Cell::new(None),
            force_dark_verdict: OnceCell::new(),
        });
        let mut clients = self.clients.borrow_mut();
        clients.entry(client).or_default().image_frames.insert(id, image_frame);
    }

    pub fn unregister_image_frame(&self, client: WebContentClientId, id: u64) {
        if let Some(resources) = self.clients.borrow_mut().get_mut(&client) {
            resources.image_frames.remove(&id);
        }
    }

    fn registered_image_frame(&self, client: WebContentClientId, id: u64) -> Option<Rc<RegisteredImageFrame>> {
        self.clients.borrow().get(&client)?.image_frames.get(&id).cloned()
    }

    /// The image frame that the client registered, unless it has no pixels at the time.
    pub fn image_frame(&self, client: WebContentClientId, id: u64) -> Option<ImageFrameHandle> {
        self.registered_image_frame(client, id)?.frame.borrow().clone()
    }

    /// The fonts and the image frames that commands of 2D canvases of the client name, as they are now, if they name
    /// any. The descriptions came with the commands.
    pub fn canvas_2d_resources(
        &self,
        client: WebContentClientId,
        summary: &Canvas2DTapeSummary,
    ) -> Option<DrawnResources> {
        if summary.font_ids.is_empty() && summary.image_frame_ids.is_empty() {
            return None;
        }
        let clients = self.clients.borrow();
        let resources = clients.get(&client)?;
        let described_fonts = resources.canvas_2d_fonts.fonts.borrow();
        let fonts = summary.font_ids.iter();
        let image_frames = summary.image_frame_ids.iter();
        Some(DrawnResources {
            fonts: RefCell::new(
                fonts
                    .filter_map(|id| Some((*id, described_fonts.get(id)?.clone())))
                    .collect(),
            ),
            image_frames: RefCell::new(
                image_frames
                    .filter_map(|id| Some((*id, resources.image_frames.get(id)?.clone())))
                    .filter(|(_, image_frame)| image_frame.frame.borrow().is_some())
                    .collect(),
            ),
        })
    }

    /// Takes in the fonts that come with a canvas 2D stream, and lets go of those that came with the one before.
    pub fn describe_canvas_2d_fonts(
        &self,
        client: WebContentClientId,
        descriptions: &[FontDescription],
    ) -> Result<(), Misbehavior> {
        let fonts = std::mem::take(&mut self.clients.borrow_mut().entry(client).or_default().canvas_2d_fonts);
        self.take_described_fonts(&fonts, client, descriptions)?;
        let ids: Vec<u64> = descriptions.iter().map(|description| description.id.0).collect();
        fonts.retain_only_fonts(&ids);
        self.clients.borrow_mut().entry(client).or_default().canvas_2d_fonts = fonts;
        Ok(())
    }

    /// Has `drawn` hold the image frames that it holds none for as the client registered them, and answers whether it
    /// then holds one for each. It takes none where one of them is missing.
    pub fn take_registered_image_frames(
        &self,
        drawn: &DrawnResources,
        client: WebContentClientId,
        ids: &[u64],
    ) -> bool {
        let mut image_frames = drawn.image_frames.borrow_mut();
        let missing: Option<Vec<_>> = ids
            .iter()
            .filter(|id| !image_frames.contains_key(id))
            .map(|&id| Some((id, self.registered_image_frame(client, id)?)))
            .collect();
        let Some(missing) = missing else {
            return false;
        };
        image_frames.extend(missing);
        true
    }

    /// Shows other pixels, or none, under the id that display lists keep drawing, as an animated image moves to its
    /// next frame, or a still image is decoded. Answers which contexts draw the image.
    pub fn replace_pixels_of_image(
        &self,
        client: WebContentClientId,
        id: u64,
        frame: Option<&ImageFrameHandle>,
    ) -> Vec<CompositorContextId> {
        let Some(image_frame) = self.registered_image_frame(client, id) else {
            return Vec::new();
        };
        let old_frame = image_frame.frame.replace(frame.cloned());
        let generation = self.last_pixel_generation.get() + 1;
        self.last_pixel_generation.set(generation);
        image_frame.pixel_generation.set(Some(generation));
        drop(old_frame);
        self.contexts
            .borrow()
            .iter()
            .filter(|(_, context)| context.page.holds_image_frame(&image_frame, id))
            .map(|(&context_id, _)| context_id)
            .collect()
    }

    /// The image frames of the context that have other pixels than they were registered with, or a gain map.
    pub fn image_frame_contents(&self, context_id: CompositorContextId) -> HashMap<u64, ImageFrameContent> {
        let page = self.page_of(context_id);
        let image_frames = page.image_frames.borrow();
        let contents = image_frames.iter().filter_map(|(&id, image_frame)| {
            let frame = image_frame.frame.borrow();
            let gain_map_headroom = frame.as_ref().map_or(1.0, ImageFrameHandle::gain_map_headroom);
            let pixel_generation = image_frame.pixel_generation.get();
            (pixel_generation.is_some() || gain_map_headroom > 1.0).then(|| {
                let content = ImageFrameContent {
                    id,
                    pixel_generation: pixel_generation.unwrap_or(u64::MAX),
                    gain_map_headroom,
                };
                (id, content)
            })
        });
        contents.collect()
    }
}

/// A `Gfx::DecodedImageFrame`.
/// cbindgen:no-export
#[repr(C)]
pub struct DecodedImageFrame([u8; 0]);

/// The pixels of an image frame that a painting draws, which are null for one that it does not hold, or that has none
/// at the time.
#[repr(C)]
pub struct FfiDrawnImageFrame {
    pub frame: *const DecodedImageFrame,
    pub natural_size: IntSize,
    pub image_frame: *const RegisteredImageFrame,
}

/// The font, or null for one that the painting does not hold. It lives for as long as the painting that asks.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_drawn_font(resources: &DrawnResources, id: u64) -> *const FontFacts<'_> {
    let fonts = resources.fonts.borrow();
    fonts.get(&id).map_or(std::ptr::null(), |font| font.as_raw().cast())
}

/// Writes the image frame, which lives for as long as the painting that asks. Answers false for one that the painting
/// does not hold, or that has no pixels at the time.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_drawn_image_frame(
    resources: &DrawnResources,
    id: u64,
    drawn: &mut FfiDrawnImageFrame,
) -> bool {
    let image_frames = resources.image_frames.borrow();
    let Some(image_frame) = image_frames.get(&id) else {
        return false;
    };
    let frame = image_frame.frame.borrow();
    let Some(frame) = frame.as_ref() else {
        return false;
    };
    *drawn = FfiDrawnImageFrame {
        frame: frame.as_raw().cast(),
        natural_size: image_frame.natural_size,
        image_frame: Rc::as_ptr(image_frame),
    };
    true
}

/// Whether force-dark inverts the image, drawn as an image or as a background fill.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_force_dark_inverts_image_frame(image_frame: &RegisteredImageFrame, as_fill: bool) -> bool {
    image_frame
        .force_dark_verdict()
        .is_some_and(|verdict| if as_fill { verdict.as_fill } else { verdict.as_image })
}

#[cfg(test)]
mod ffi_test_stubs {
    use std::ffi::c_void;

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_decoded_image_frame_release(_: *const c_void) {}

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_process_font_database() -> *const c_void {
        std::ptr::null()
    }

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_process_typeface_destroyed(_: u64) {}

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_gfx_rasterizer_data_destroy(_: *mut c_void) {}

    #[unsafe(no_mangle)]
    extern "C" fn ladybird_utf16_string_unref(_: usize) {}
}
