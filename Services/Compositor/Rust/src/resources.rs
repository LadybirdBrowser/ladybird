/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image frames that clients register, and those that each context draws.

use crate::host::WebContentClientId;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::force_dark::ImageVerdict;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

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

/// The image frames that a painting draws, each under the id that its commands name it by. The painters of C++ look them up,
/// for which a pointer to this is a `Compositor::DrawnResources`.
#[derive(Default)]
pub struct DrawnResources {
    image_frames: RefCell<HashMap<u64, Rc<RegisteredImageFrame>>>,
}

impl DrawnResources {
    /// The image frame, unless it has no pixels at the time.
    pub fn image_frame(&self, id: u64) -> Option<ImageFrameHandle> {
        self.image_frames.borrow().get(&id)?.frame.borrow().clone()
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

#[derive(Default)]
pub struct Resources {
    registered_image_frames: RefCell<HashMap<WebContentClientId, HashMap<u64, Rc<RegisteredImageFrame>>>>,
    /// What the page of each context draws.
    pages: RefCell<HashMap<CompositorContextId, Rc<DrawnResources>>>,
    last_pixel_generation: Cell<u64>,
}

impl Resources {
    pub fn add_context(&self, context_id: CompositorContextId) -> Rc<DrawnResources> {
        self.pages.borrow_mut().entry(context_id).or_default().clone()
    }

    pub fn forget_context(&self, context_id: CompositorContextId) {
        self.pages.borrow_mut().remove(&context_id);
    }

    pub fn forget_client(&self, client: WebContentClientId) {
        self.registered_image_frames.borrow_mut().remove(&client);
    }

    pub fn page_of(&self, context_id: CompositorContextId) -> Rc<DrawnResources> {
        self.pages.borrow()[&context_id].clone()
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
        let mut clients = self.registered_image_frames.borrow_mut();
        clients.entry(client).or_default().insert(id, image_frame);
    }

    pub fn unregister_image_frame(&self, client: WebContentClientId, id: u64) {
        if let Some(image_frames) = self.registered_image_frames.borrow_mut().get_mut(&client) {
            image_frames.remove(&id);
        }
    }

    fn registered_image_frame(&self, client: WebContentClientId, id: u64) -> Option<Rc<RegisteredImageFrame>> {
        self.registered_image_frames.borrow().get(&client)?.get(&id).cloned()
    }

    /// The image frame that the client registered, unless it has no pixels at the time.
    pub fn image_frame(&self, client: WebContentClientId, id: u64) -> Option<ImageFrameHandle> {
        self.registered_image_frame(client, id)?.frame.borrow().clone()
    }

    /// Those of the image frames that the client registered and that have pixels at the time.
    pub fn image_frames_with_pixels(&self, client: WebContentClientId, ids: &[u64]) -> DrawnResources {
        let image_frames = ids.iter().filter_map(|&id| {
            let image_frame = self.registered_image_frame(client, id)?;
            let has_pixels = image_frame.frame.borrow().is_some();
            has_pixels.then_some((id, image_frame))
        });
        DrawnResources {
            image_frames: RefCell::new(image_frames.collect()),
        }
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

    /// Lets go of the image frames that the context no longer draws, and answers their ids.
    pub fn keep_only_image_frames(&self, context_id: CompositorContextId, ids: &[u64]) -> Vec<u64> {
        retain_only(&self.page_of(context_id).image_frames, ids)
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
        self.pages
            .borrow()
            .iter()
            .filter(|(_, page)| page.holds_image_frame(&image_frame, id))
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
