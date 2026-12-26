/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The typefaces and the images that each compositor holds for this process. Display lists, canvas commands and WebGL
//! commands name them by id, on whichever thread they are posted from.

use crate::painting::drawn_image::{DrawnImage, EncodedImage, EncodedImageHandle};
use libcompositing_rust::display_list::commands::ImageFrameResourceId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    RegisterEncodedImages, RegisterImageFrames, RegisterTypeface, UnregisterImageFrame, UnregisterTypeface,
};
use libcompositing_rust::ipc_types::{Compositing_DisplayListImageFrameResource, Compositing_EncodedImageResource};
use libgfx_rust::font::FontHandle;
use libgfx_rust::image_frame::{ImageFrameHandle, ImageFrameIdentity, set_image_frame_destruction_observer};
use libgfx_rust::typeface::set_typeface_destruction_observer;
use libgfx_rust::typeface_source::TypefaceSource;
use libipc_rust::MAX_MESSAGE_ATTACHMENT_COUNT;
use libipc_rust::cpp_connection::{FfiThreadSafeMessagePoster, ThreadSafeMessagePoster};
use libipc_rust::wire::EndpointMessage;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// An image frame carries the descriptor of its shared bitmap.
const MAX_IMAGE_FRAMES_PER_MESSAGE: usize = 100;
/// An encoded image carries the descriptor of its data, and may carry that of its pixels.
const MAX_ENCODED_IMAGES_PER_MESSAGE: usize = MAX_IMAGE_FRAMES_PER_MESSAGE / 2;
const _: () = assert!(MAX_IMAGE_FRAMES_PER_MESSAGE <= MAX_MESSAGE_ATTACHMENT_COUNT);

struct Compositor {
    poster: ThreadSafeMessagePoster,
    typeface_ids: HashSet<u64>,
    /// A frame decoded again takes the id of the frame it replaces, so an id is unregistered only by the identity that is
    /// registered under it.
    image_frames: HashMap<u64, ImageFrameIdentity>,
    encoded_image_ids: HashSet<u64>,
}

/// A registration is posted while this is locked, so that it reaches the compositor ahead of whatever any thread then posts
/// that names what it registers. No typeface or image frame may be dropped meanwhile, as that takes the lock.
static COMPOSITORS: Mutex<Vec<Compositor>> = Mutex::new(Vec::new());

fn compositors() -> MutexGuard<'static, Vec<Compositor>> {
    COMPOSITORS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_same(poster: &ThreadSafeMessagePoster, other: &ThreadSafeMessagePoster) -> bool {
    poster.as_cpp_poster() == other.as_cpp_poster()
}

extern "C" fn unregister_typeface(typeface_id: u64) {
    for compositor in &mut *compositors() {
        if compositor.typeface_ids.remove(&typeface_id) {
            compositor.post(UnregisterTypeface { typeface_id });
        }
    }
}

extern "C" fn unregister_image_frame(id: u64, identity: ImageFrameIdentity) {
    for compositor in &mut *compositors() {
        if compositor.image_frames.get(&id) == Some(&identity) {
            compositor.image_frames.remove(&id);
            compositor.post(UnregisterImageFrame {
                image_frame_id: ImageFrameResourceId(id),
            });
        }
    }
}

pub(crate) fn unregister_encoded_image(id: u64) {
    for compositor in &mut *compositors() {
        if compositor.encoded_image_ids.remove(&id) {
            compositor.post(UnregisterImageFrame {
                image_frame_id: ImageFrameResourceId(id),
            });
        }
    }
}

/// Posts a message to every compositor that has the encoded image registered, after `change`, which a compositor that
/// registers the image later finds done.
pub(crate) fn change_encoded_image<M: EndpointMessage>(id: u64, change: impl FnOnce(), message: impl Fn() -> M) {
    let compositors = compositors();
    change();
    for compositor in compositors.iter() {
        if compositor.encoded_image_ids.contains(&id) {
            compositor.post(message());
        }
    }
}

enum Image<'a> {
    Frame(&'a ImageFrameHandle),
    Encoded(&'a EncodedImageHandle),
}

impl Compositor {
    fn post<M: EndpointMessage>(&self, message: M) -> bool {
        let posted = self.poster.try_post(message);
        posted.expect("a message to the compositor encodes")
    }

    fn register_typefaces<'a>(&mut self, fonts: impl IntoIterator<Item = &'a FontHandle>) -> bool {
        for font in fonts {
            let typeface = font.typeface();
            let typeface_id = typeface.facts().id.0;
            if self.typeface_ids.contains(&typeface_id) {
                continue;
            }
            let typeface = TypefaceSource::of(typeface);
            if !self.post(RegisterTypeface { typeface_id, typeface }) {
                return false;
            }
            self.typeface_ids.insert(typeface_id);
        }
        true
    }

    fn register_images<'a>(&mut self, images: impl IntoIterator<Item = Image<'a>>) -> bool {
        let mut image_frames = Vec::new();
        let mut encoded_images = Vec::new();
        for image in images {
            match image {
                Image::Frame(frame) => {
                    if self.image_frames.insert(frame.id(), frame.identity()) != Some(frame.identity()) {
                        image_frames.push(Compositing_DisplayListImageFrameResource {
                            id: ImageFrameResourceId(frame.id()),
                            frame: frame.to_message(),
                        });
                    }
                }
                Image::Encoded(image) => {
                    if self.encoded_image_ids.insert(image.id()) {
                        encoded_images.push(image.to_message());
                    }
                }
            }
            if image_frames.len() == MAX_IMAGE_FRAMES_PER_MESSAGE && !self.post_image_frames(&mut image_frames)
                || encoded_images.len() == MAX_ENCODED_IMAGES_PER_MESSAGE
                    && !self.post_encoded_images(&mut encoded_images)
            {
                return false;
            }
        }
        self.post_encoded_images(&mut encoded_images) && self.post_image_frames(&mut image_frames)
    }

    fn post_image_frames(&self, image_frames: &mut Vec<Compositing_DisplayListImageFrameResource>) -> bool {
        image_frames.is_empty()
            || self.post(RegisterImageFrames {
                image_frames: std::mem::take(image_frames),
            })
    }

    fn post_encoded_images(&self, images: &mut Vec<Compositing_EncodedImageResource>) -> bool {
        images.is_empty()
            || self.post(RegisterEncodedImages {
                images: std::mem::take(images),
            })
    }
}

/// Answers whether the compositor could still be reached.
fn register<'a>(
    poster: &ThreadSafeMessagePoster,
    fonts: impl IntoIterator<Item = &'a FontHandle>,
    images: impl IntoIterator<Item = Image<'a>>,
) -> bool {
    let mut compositors = compositors();
    let compositor = compositors.iter_mut().find(|it| is_same(&it.poster, poster));
    compositor.is_some_and(|compositor| compositor.register_typefaces(fonts) && compositor.register_images(images))
}

/// Registers what is posted next to the compositor names, and answers whether the compositor could still be reached. The
/// caller holds the fonts and the images until it has posted that.
pub(crate) fn register_fonts_and_images(
    poster: &ThreadSafeMessagePoster,
    fonts: &[FontHandle],
    images: &[DrawnImage],
) -> bool {
    let images = images.iter().map(|image| match image {
        DrawnImage::Frame(frame) => Image::Frame(frame),
        DrawnImage::Encoded(image) => Image::Encoded(image),
    });
    register(poster, fonts, images)
}

/// As above, for what has no encoded images.
pub fn register_fonts_and_image_frames(
    poster: &ThreadSafeMessagePoster,
    fonts: &[&FontHandle],
    image_frames: &[&ImageFrameHandle],
) -> bool {
    register(
        poster,
        fonts.iter().copied(),
        image_frames.iter().map(|frame| Image::Frame(frame)),
    )
}

/// Has the compositor at the other end of the poster start out with nothing registered.
///
/// # Safety
///
/// `poster` must hold one reference to a live poster, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_resources_start_registering(poster: FfiThreadSafeMessagePoster) {
    set_typeface_destruction_observer(unregister_typeface);
    set_image_frame_destruction_observer(unregister_image_frame);
    compositors().push(Compositor {
        // SAFETY: Guaranteed by the caller.
        poster: unsafe { ThreadSafeMessagePoster::adopt(poster) },
        typeface_ids: HashSet::new(),
        image_frames: HashMap::new(),
        encoded_image_ids: HashSet::new(),
    });
}

/// # Safety
///
/// `poster` must hold one reference to a live poster, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_resources_stop_registering(poster: FfiThreadSafeMessagePoster) {
    // SAFETY: Guaranteed by the caller.
    let poster = unsafe { ThreadSafeMessagePoster::adopt(poster) };
    compositors().retain(|compositor| !is_same(&compositor.poster, &poster));
}

/// Answers whether the compositor could still be reached.
///
/// # Safety
///
/// `poster` must hold one reference to a live poster, which the caller gives up, and `image_frame` must be a live
/// `Gfx::DecodedImageFrame`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_resources_register_image_frame(
    poster: FfiThreadSafeMessagePoster,
    image_frame: *const c_void,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (poster, image_frame) = unsafe {
        (
            ThreadSafeMessagePoster::adopt(poster),
            ImageFrameHandle::retain(image_frame),
        )
    };
    register_fonts_and_image_frames(&poster, &[], &[&image_frame])
}

/// Answers the id of the image, or 0 if the compositor could not be reached any more.
///
/// # Safety
///
/// `poster` must hold one reference to a live poster, which the caller gives up, and `image` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_resources_register_encoded_image(
    poster: FfiThreadSafeMessagePoster,
    image: *const c_void,
) -> u64 {
    // SAFETY: Guaranteed by the caller.
    let (poster, image) = unsafe {
        (
            ThreadSafeMessagePoster::adopt(poster),
            EncodedImageHandle::retain(image.cast::<EncodedImage>()),
        )
    };
    if register(&poster, [], [Image::Encoded(&image)]) {
        image.id()
    } else {
        0
    }
}
