/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image an element shows in its image box: the image of the current request of an img element, or the image of
//! the shared resource request of an image button, an SVG image element, or an object or embed element.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::decoded_image::SHARED_RESOURCE_REQUEST_FACTS_OFFSET;

crate::stage::main_thread_ffi_entries!(without_host);

/// The image of an element that shows the image of a shared resource request, which C++ embeds in SVGImageElement,
/// HTMLObjectElement and HTMLEmbedElement, and at the start of the type specific state of HTMLInputElement.
#[repr(C)]
pub struct ImageProviderCore {
    /// The C++ HTML::SharedResourceRequest whose image the element shows, or null. The element traces it.
    pub resource_request: Cell<*const c_void>,
    /// The raw GC::WeakImpl of the decoded image data that the element registered with as a client, or 0.
    pub registered_image_data: Cell<usize>,
}

/// Where SVGImageElement holds its ImageProviderCore, which SVG/SVGImageElement.cpp asserts.
pub const SVG_IMAGE_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET: usize = 264;
/// Where HTMLObjectElement holds its ImageProviderCore, which HTML/HTMLObjectElement.cpp asserts.
pub const HTML_OBJECT_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET: usize = 240;
/// Where HTMLEmbedElement holds its ImageProviderCore, which HTML/HTMLEmbedElement.cpp asserts.
pub const HTML_EMBED_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET: usize = 240;
/// Where HTMLInputElement holds the pointer to its type specific state, which starts with an ImageProviderCore, as
/// HTML/HTMLInputElement.cpp asserts.
pub const HTML_INPUT_ELEMENT_TYPE_SPECIFIC_STATE_OFFSET: usize = 248;

/// Whether `element` shows the image of a shared resource request in its image box, and its ImageProviderCore if it has
/// one: only an input element allocates it later, with its type specific state.
fn image_provider_core(element: NodeRef) -> Option<Option<&'static ImageProviderCore>> {
    let cell = NonNull::from(element.cell()).cast::<u8>();
    let core = match element.class_id() {
        NodeClassId::SVGImageElement => {
            // SAFETY: SVGImageElement holds an ImageProviderCore at the offset, which lives as long as the element.
            unsafe { cell.add(SVG_IMAGE_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET) }
        }
        NodeClassId::HTMLObjectElement => {
            // SAFETY: HTMLObjectElement holds an ImageProviderCore at the offset, which lives as long as the element.
            unsafe { cell.add(HTML_OBJECT_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET) }
        }
        NodeClassId::HTMLEmbedElement => {
            // SAFETY: HTMLEmbedElement holds an ImageProviderCore at the offset, which lives as long as the element.
            unsafe { cell.add(HTML_EMBED_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET) }
        }
        NodeClassId::HTMLInputElement => {
            // SAFETY: HTMLInputElement holds the pointer to its type specific state at the offset, which is null until
            //         it allocates the state, and then points at the state until the element dies.
            let state = unsafe {
                cell.add(HTML_INPUT_ELEMENT_TYPE_SPECIFIC_STATE_OFFSET)
                    .cast::<*mut u8>()
                    .read()
            };
            let Some(state) = NonNull::new(state) else {
                return Some(None);
            };
            state
        }
        _ => return None,
    };
    // SAFETY: The core lives as long as the element, which the caller keeps alive while it uses the core.
    Some(Some(unsafe { core.cast::<ImageProviderCore>().as_ref() }))
}

/// The decoded image data of the C++ HTML::SharedResourceRequest at `request`, or none.
///
/// # Safety
///
/// `request` must be a live shared resource request.
unsafe fn image_data_of_shared_resource_request(request: NonNull<c_void>) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller. The facts of a shared resource request start with its image data.
    NonNull::new(unsafe {
        request
            .cast::<u8>()
            .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET)
            .cast::<*mut c_void>()
            .read()
    })
}

/// The decoded image data that `element` shows in its image box, or none, and the pixel density it shows the image at:
/// the current pixel density of the current request of an img element, and 1 for any other image. None for an element
/// that shows no image in an image box.
fn shown_image_data(element: NodeRef) -> Option<(Option<NonNull<c_void>>, f32)> {
    if element.class_id() == NodeClassId::HTMLImageElement {
        return Some(crate::html::image::current_image_data(element));
    }
    let image_data = image_provider_core(element)?
        .and_then(|core| NonNull::new(core.resource_request.get().cast_mut()))
        // SAFETY: The element traces its shared resource request, which lives as long as the core names it.
        .and_then(|request| unsafe { image_data_of_shared_resource_request(request) });
    Some((image_data, 1.0))
}

/// The C++ HTML::DecodedImageData that the element `element` shows in its image box, or null, and the pixel density it
/// shows it at in `density`, which is 0 for an element that shows no image in an image box.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_element_shown_image_data(element: &NodeCell, density: &mut f32) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let Some((image_data, shown_density)) = shown_image_data(element) else {
        *density = 0.0;
        return core::ptr::null_mut();
    };
    *density = shown_density;
    image_data.map_or(core::ptr::null_mut(), NonNull::as_ptr)
}
