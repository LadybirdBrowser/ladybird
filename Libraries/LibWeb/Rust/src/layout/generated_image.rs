/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image of generated content that an image box shows: the content of an element or pseudo-element that is a single
//! image, or the image of a list marker. The box's row owns it in the host tables, which destroy it with the row.
//!
//! The image is the one entry of a client set of the document's CSS image resources, see the bindings crate's
//! css::image_resources, which tells it when the image data of its resource changes.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::WeakImpl;

use super::layout_changes::render_state_set_needs_layout_update;
use super::node_data::NodeSlotId;
use super::style_images::{
    drop_image_client_set, request_document_repaint, resolution_and_resource, weak_image_data, weak_node,
};
use crate::css::css_pixels::CssPixels;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::html::image_provider::natural_size_of_image_data_at;
use crate::painting::host::FfiNaturalSize;
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!();

/// The image of generated content that an image box shows.
pub(crate) struct GeneratedImage {
    /// The host of the box's document, which outlives the box's row.
    host: NonNull<DocumentHost>,
    slot: NodeSlotId,
    /// The document of the box, which repaints as the image changes.
    document: WeakImpl,
    /// Whether the box is still in the layout tree.
    is_attached: Cell<bool>,
    /// The document's CSS image resources, which hold the client set, or none for an image that names no resource. The
    /// document holds the resources, so the image only loses them when the document is collected, which collects the
    /// client sets that are left along with the resources.
    resources: Option<WeakImpl>,
    client_set: Cell<u64>,
    /// The image data of the image. NB: The request of the resource keeps the image data alive while the client set is
    /// registered.
    image_data: RefCell<Option<WeakImpl>>,
    /// The resolution of the option of an image-set() that the image is, which divides the natural size of its image
    /// data, or 0 for an image that is not one.
    resolution: f64,
}

impl GeneratedImage {
    /// The image data of the image, or none.
    pub(crate) fn image_data(&self) -> Option<NonNull<c_void>> {
        self.image_data.borrow().as_ref().and_then(WeakImpl::cell)
    }

    /// The natural size of the image, or zero while it has no image data.
    pub(crate) fn natural_size(&self) -> FfiNaturalSize {
        let Some(image_data) = self.image_data() else {
            return FfiNaturalSize {
                width: Some(CssPixels::default()).into(),
                height: Some(CssPixels::default()).into(),
                has_aspect_ratio: false,
                aspect_ratio_numerator: CssPixels::default(),
                aspect_ratio_denominator: CssPixels::default(),
            };
        };
        // SAFETY: The image data is live, and the image is only used on the main thread.
        unsafe { natural_size_of_image_data_at(image_data, self.resolution) }
    }

    /// The natural size of the image as a box that shows it reads it: absent while the image has no image data.
    pub(crate) fn shown_natural_size(&self) -> FfiNaturalSize {
        if self.image_data().is_some() {
            return self.natural_size();
        }
        FfiNaturalSize {
            width: None.into(),
            height: None.into(),
            has_aspect_ratio: false,
            aspect_ratio_numerator: CssPixels::default(),
            aspect_ratio_denominator: CssPixels::default(),
        }
    }

    fn host(&self) -> &DocumentHost {
        // SAFETY: The host outlives the rows of its document, which own their images.
        unsafe { self.host.as_ref() }
    }

    /// The box's replaced content facts are derived from the natural size of the image it shows, which the image
    /// publishes to the box's row as it is handed over and as its image loads: zero while the image is not available.
    fn publish_natural_size(&self) {
        super::layout_changes::set_owned_image_natural_size(self.host(), self.slot, self.natural_size());
    }

    fn drop_client_set(&self) {
        *self.image_data.borrow_mut() = None;
        let client_set = self.client_set.replace(0);
        // SAFETY: The image is only used on the main thread.
        let mut main_thread = unsafe { main_thread(self.host()) };
        drop_image_client_set(&mut main_thread, self.resources.as_ref(), client_set);
    }

    /// The box left the layout tree, and the image stops hearing of its image.
    pub(crate) fn box_was_detached(&self) {
        self.drop_client_set();
        self.is_attached.set(false);
    }
}

impl Drop for GeneratedImage {
    fn drop(&mut self) {
        self.drop_client_set();
    }
}

/// Hears of a change of the image data of the one entry of the client set of `owner`, a GeneratedImage.
unsafe extern "C" fn image_did_update(
    owner: *mut c_void,
    _entry: u32,
    image_data: *mut c_void,
    _url: *const u8,
    _url_length: usize,
    _flags: u8,
) {
    // SAFETY: The client set names the image that owns it, which drops it before it goes.
    let image = unsafe { &*owner.cast::<GeneratedImage>() };
    *image.image_data.borrow_mut() = weak_image_data(image_data);
    if !image.is_attached.get() {
        return;
    }
    image.publish_natural_size();
    let host = image.host();
    crate::painting::paint_changes::queue_generated_image_paint_facts(host, image.slot, image);
    // SAFETY: The client set calls the handler on the main thread.
    let mut main_thread = unsafe { main_thread(host) };
    request_document_repaint(&mut main_thread, &image.document);
    render_state_set_needs_layout_update(host, image.slot);
}

/// Gives the image box `slot` the image of generated content that it shows, the `<image>` `image`, a StyleValueData, as
/// a device with `device_pixels_per_css_pixel` device pixels per CSS pixel shows it: the resource of the CSS image
/// resources `resources` of the document `document` that it names, if any. Answers whether the image is already there.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, `document` its live document, `resources` the live
/// CSS image resources of the document, and `image` a live style value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn layout_attach_generated_image(
    host: &DocumentHost,
    slot: NodeSlotId,
    document: &NodeCell,
    resources: NonNull<c_void>,
    image: *const c_void,
    device_pixels_per_css_pixel: f64,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (resolution, image) = resolution_and_resource(unsafe { &*image.cast() }, device_pixels_per_css_pixel);
    let document = weak_node(document);
    let generated = Box::new(GeneratedImage {
        host: NonNull::from(host),
        slot,
        document,
        is_attached: Cell::new(true),
        // SAFETY: Guaranteed by the caller.
        resources: (!image.is_null()).then(|| unsafe { WeakImpl::for_cell(resources) }),
        client_set: Cell::new(0),
        image_data: RefCell::new(None),
        resolution,
    });
    if !image.is_null() {
        // SAFETY: Guaranteed by the caller.
        let mut main_thread = unsafe { main_thread(host) };
        let owner = NonNull::from(&*generated).cast();
        let mut image_data = [core::ptr::null_mut()];
        // SAFETY: Guaranteed by the caller. The image drops the client set before it goes, and its box keeps it where
        //         it is.
        let client_set = unsafe {
            hooks::create_image_client_set(
                &mut main_thread,
                resources,
                owner,
                image_did_update,
                0,
                &[image],
                0,
                &mut image_data,
            )
        };
        generated.client_set.set(client_set);
        *generated.image_data.borrow_mut() = weak_image_data(image_data[0]);
    }
    let is_available = generated.image_data().is_some();
    generated.publish_natural_size();
    host.host_tables().set_owned_image_provider(slot, generated);
    if is_available {
        render_state_set_needs_layout_update(host, slot);
    }
    is_available
}
