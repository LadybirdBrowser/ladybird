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

use crate::css::style_value::StyleValueData;
use crate::dom::document::device_pixels_per_css_pixel_for_style;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use core::cell::{Cell, RefCell};
use core::ptr::NonNull;

use super::layout_changes::render_state_set_needs_layout_update;
use super::node_data::NodeSlotId;
use super::style_images::{ImageClientSet, PaintTimingElement, request_document_repaint, resolution_and_resource};
use crate::css::css_pixels::CssPixels;
use crate::dom::weak_node::WeakNode;
use crate::html::decoded_image::{DecodedImageDataRef, WeakDecodedImageData};
use crate::html::image_hooks::{ImageClient, ImageUpdate};
use crate::painting::host::FfiNaturalSize;
use crate::render_state::DocumentHost;

crate::stage::main_thread_ffi_entries!();

/// The image of generated content that an image box shows.
pub(crate) struct GeneratedImage {
    /// The host of the box's document, which outlives the box's row.
    host: NonNull<DocumentHost>,
    slot: NodeSlotId,
    /// The document of the box, which repaints as the image changes.
    document: WeakNode,
    /// The client set of the image, or none for an image that names no resource, or whose box left the layout tree.
    client_set: Cell<Option<ImageClientSet>>,
    /// The image data of the image. NB: The request of the resource keeps the image data alive while the client set is
    /// registered.
    image_data: RefCell<Option<WeakDecodedImageData>>,
    /// The resolution of the option of an image-set() that the image is, which divides the natural size of its image
    /// data, or 0 for an image that is not one.
    resolution: f64,
    /// The element that paint timing attributes the image to, if any.
    paint_timing_element: Option<PaintTimingElement>,
}

impl GeneratedImage {
    /// The image data of the image, or none.
    pub(crate) fn image_data(&self) -> Option<DecodedImageDataRef> {
        self.image_data.borrow().as_ref().and_then(WeakDecodedImageData::get)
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
        image_data.natural_size_at(self.resolution)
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

    /// The box left the layout tree, and the image stops hearing of its image.
    pub(crate) fn box_was_detached(&self) {
        self.image_data.replace(None);
        self.client_set.take();
    }
}

impl ImageClient for GeneratedImage {
    fn image_did_update(&self, update: ImageUpdate<'_>) {
        self.image_data
            .replace(update.image_data.map(WeakDecodedImageData::new));
        self.publish_natural_size();
        let host = self.host();
        crate::painting::paint_changes::queue_generated_image_paint_facts(host, self.slot, self);
        // SAFETY: The client set calls its client on the main thread.
        let mut main_thread = unsafe { main_thread(host) };
        // INTEROP: The image of the content property counts for paint timing like a background image, as in other engines.
        if let Some(url) = update.url_for_paint_timing
            && let Some(element) = &self.paint_timing_element
        {
            element.process_an_image_that_finished_loading(&mut main_thread, url, update.image_data);
        }
        request_document_repaint(&mut main_thread, &self.document);
        render_state_set_needs_layout_update(host, self.slot);
    }
}

/// Gives the image box `slot` the image of generated content that it shows, the `<image>` `image`: the CSS image
/// resource of `document` that it names, if any. Paint timing attributes the image to `paint_timing_element`, if any.
/// Answers whether the image is already there.
pub(crate) fn attach_generated_image(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    slot: NodeSlotId,
    document: NodeRef,
    image: &StyleValueData,
    paint_timing_element: Option<PaintTimingElement>,
) -> bool {
    let (resolution, image) = resolution_and_resource(image, device_pixels_per_css_pixel_for_style(document));
    let generated = Box::new(GeneratedImage {
        host: NonNull::from(host),
        slot,
        document: WeakNode::new(document),
        client_set: Cell::new(None),
        image_data: RefCell::new(None),
        resolution,
        paint_timing_element,
    });
    if image.is_some() {
        let mut image_data = [None];
        // SAFETY: The image drops the client set as it goes, and its box keeps it where it is.
        let client_set = unsafe {
            ImageClientSet::new(
                main_thread,
                document.cell(),
                &*generated,
                None,
                &[image],
                usize::from(generated.paint_timing_element.is_some()),
                &mut image_data,
            )
        };
        generated.client_set.set(Some(client_set));
        generated
            .image_data
            .replace(image_data[0].map(WeakDecodedImageData::new));
    }
    let is_available = generated.image_data().is_some();
    generated.publish_natural_size();
    host.host_tables().set_owned_image_provider(slot, generated);
    if is_available {
        render_state_set_needs_layout_update(host, slot);
    }
    is_available
}
