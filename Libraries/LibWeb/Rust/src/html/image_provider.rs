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

use libgc_api::Trace;
use liburl_rust::{RustUrl, Url};

use crate::css::css_pixels::CssPixels;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::trace::WrappableMember;
use crate::html::bitmap_image::{BitmapImage, rust_bitmap_image_current_frame};
use crate::html::decoded_image::{
    DecodedImageKind, SHARED_RESOURCE_REQUEST_FACTS_OFFSET, SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET,
    SHARED_RESOURCE_REQUEST_STATE_FETCHING, SHARED_RESOURCE_REQUEST_STATE_NEW, facts_of,
};
use crate::layout::used_values::OptionalCssPixels;
use crate::painting::host::{FfiImageContent, FfiImageContentKind, FfiNaturalSize};
use crate::svg::svg_image_element;
use crate::svg::svg_svg_element::active_view_box;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    fn web_html_shared_resource_request_for_url(document: RawNodeRef, url: *const c_void) -> NonNull<c_void>;
    /// Registers `element` as a client of `image_data`, if it is not null, and remembers that in `registered`.
    fn web_html_register_image_client(element: RawNodeRef, registered: *mut usize, image_data: *mut c_void);
    /// Unregisters `element` from what `registered` remembers.
    fn web_html_unregister_image_client(element: RawNodeRef, registered: *mut usize);
}

/// The image that an element which keeps its state in Rust shows: that of a shared resource request.
#[derive(Default)]
pub(crate) struct ElementImage {
    /// The C++ HTML::SharedResourceRequest whose image the element shows, or null.
    resource_request: WrappableMember,
    /// The raw GC::WeakImpl of the decoded image data that the element registered with as a client, or 0.
    registered_image_data: Cell<usize>,
}

// SAFETY: Visits the resource request in place. The other field holds no cell.
unsafe impl Trace for ElementImage {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.resource_request.trace(visitor);
    }
}

impl ElementImage {
    /// The C++ HTML::SharedResourceRequest, if there is one.
    pub(crate) fn resource_request(&self) -> Option<NonNull<c_void>> {
        self.resource_request.get()
    }

    /// The C++ HTML::DecodedImageData of the resource request, if it has loaded.
    pub(crate) fn image_data(&self) -> Option<NonNull<c_void>> {
        // SAFETY: The member keeps the resource request alive.
        unsafe { image_data_of_shared_resource_request(self.resource_request.get()?) }
    }

    /// Replaces the resource request of `element`, whose image this is.
    pub(crate) fn set_resource_request(&self, element: NodeRef, resource_request: Option<NonNull<c_void>>) {
        self.unregister_client(element);
        match resource_request {
            Some(resource_request) => self.resource_request.set(resource_request),
            None => self.resource_request.clear(),
        }
    }

    /// Registers `element`, whose image this is, as a client of the image data, until it has another resource request or
    /// its finalizer calls unregister_client().
    pub(crate) fn register_client(&self, element: NodeRef) {
        let image_data = self.image_data().map_or(core::ptr::null_mut(), NonNull::as_ptr);
        // SAFETY: The element is live, and unregisters before it dies.
        unsafe { web_html_register_image_client(element, self.registered_image_data.as_ptr(), image_data) };
    }

    pub(crate) fn unregister_client(&self, element: NodeRef) {
        // SAFETY: The element is the one that registered.
        unsafe { web_html_unregister_image_client(element, self.registered_image_data.as_ptr()) };
    }
}

/// The image of an element that shows the image of a shared resource request, which C++ embeds in HTMLObjectElement
/// and HTMLEmbedElement, and at the start of the type specific state of HTMLInputElement.
#[repr(C)]
pub struct ImageProviderCore {
    /// The C++ HTML::SharedResourceRequest whose image the element shows, or null. The element traces it.
    pub resource_request: Cell<*const c_void>,
    /// The raw GC::WeakImpl of the decoded image data that the element registered with as a client, or 0.
    pub registered_image_data: Cell<usize>,
}

/// Where HTMLObjectElement holds its ImageProviderCore, which HTML/HTMLObjectElement.cpp asserts.
pub const HTML_OBJECT_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET: usize = 184;
/// Where HTMLEmbedElement holds its ImageProviderCore, which HTML/HTMLEmbedElement.cpp asserts.
pub const HTML_EMBED_ELEMENT_IMAGE_PROVIDER_CORE_OFFSET: usize = 184;
/// Where HTMLInputElement holds the pointer to its type specific state, which starts with an ImageProviderCore, as
/// HTML/HTMLInputElement.cpp asserts.
pub const HTML_INPUT_ELEMENT_TYPE_SPECIFIC_STATE_OFFSET: usize = 248;

/// Whether `element` shows the image of a shared resource request in its image box, and the C++
/// HTML::SharedResourceRequest if it has one.
fn shown_resource_request(element: NodeRef) -> Option<Option<NonNull<c_void>>> {
    if element.class_id() == NodeClassId::SVGImageElement {
        return Some(svg_image_element::resource_request(element));
    }
    let core = image_provider_core(element)?;
    Some(core.and_then(|core| NonNull::new(core.resource_request.get().cast_mut())))
}

/// Whether `element` has an ImageProviderCore, and the core if it has one already: only an input element allocates it
/// later, with its type specific state.
fn image_provider_core(element: NodeRef) -> Option<Option<&'static ImageProviderCore>> {
    let cell = NonNull::from(element.cell()).cast::<u8>();
    let core = match element.class_id() {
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
pub(crate) unsafe fn image_data_of_shared_resource_request(request: NonNull<c_void>) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller. The facts of a shared resource request start with its image data.
    NonNull::new(unsafe {
        request
            .cast::<u8>()
            .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET)
            .cast::<*mut c_void>()
            .read()
    })
}

/// The C++ HTML::SharedResourceRequest of `document` for `url` with the crossorigin state No CORS, which is created if
/// the document has none.
pub(crate) fn shared_resource_request_for_url(document: NodeRef, url: &Url) -> NonNull<c_void> {
    let url = RustUrl::from_url(url);
    // SAFETY: The document is live, and the URL lives for the call.
    unsafe { web_html_shared_resource_request_for_url(document, (&raw const url).cast()) }
}

/// The state of the C++ HTML::SharedResourceRequest at `request`.
///
/// # Safety
///
/// `request` must be a live shared resource request.
unsafe fn state_of_shared_resource_request(request: NonNull<c_void>) -> u8 {
    // SAFETY: Guaranteed by the caller. The facts of a shared resource request hold its state at the offset.
    unsafe {
        request
            .cast::<u8>()
            .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET + SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET)
            .read()
    }
}

/// Whether the C++ HTML::SharedResourceRequest at `request` is fetching.
///
/// # Safety
///
/// `request` must be a live shared resource request.
pub(crate) unsafe fn shared_resource_request_is_fetching(request: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { state_of_shared_resource_request(request) == SHARED_RESOURCE_REQUEST_STATE_FETCHING }
}

/// The decoded image data that `element` shows in its image box, or none, and the pixel density it shows the image at:
/// the current pixel density of the current request of an img element, and 1 for any other image. None for an element
/// that shows no image in an image box.
pub(crate) fn shown_image_data(element: NodeRef) -> Option<(Option<NonNull<c_void>>, f32)> {
    if element.class_id() == NodeClassId::HTMLImageElement {
        return Some(crate::html::image::current_image_data(element));
    }
    let image_data = shown_resource_request(element)?
        // SAFETY: The element keeps its shared resource request alive.
        .and_then(|request| unsafe { image_data_of_shared_resource_request(request) });
    Some((image_data, 1.0))
}

/// Whether `element` shows the image of a shared resource request that has not finished fetching yet, as a freshly
/// created request that has not started fetching counts too.
pub(crate) fn shared_resource_request_is_pending(element: NodeRef) -> bool {
    let Some(request) = shown_resource_request(element).flatten() else {
        return false;
    };
    // SAFETY: The element traces its shared resource request.
    let state = unsafe { state_of_shared_resource_request(request) };
    matches!(
        state,
        SHARED_RESOURCE_REQUEST_STATE_NEW | SHARED_RESOURCE_REQUEST_STATE_FETCHING
    )
}

/// A natural size none of whose parts are there.
fn absent_natural_size() -> FfiNaturalSize {
    FfiNaturalSize {
        width: OptionalCssPixels::from(None),
        height: OptionalCssPixels::from(None),
        has_aspect_ratio: false,
        aspect_ratio_numerator: CssPixels::default(),
        aspect_ratio_denominator: CssPixels::default(),
    }
}

/// The natural size of the C++ HTML::DecodedImageData `image_data`.
///
/// # Safety
///
/// `image_data` must be live decoded image data, and the call must be made on the main thread.
pub(crate) unsafe fn natural_size_of_image_data(image_data: NonNull<c_void>) -> FfiNaturalSize {
    // SAFETY: Guaranteed by the caller.
    let facts = unsafe { facts_of(image_data) };
    if facts.kind != DecodedImageKind::Vector {
        let width = CssPixels::from_integer(facts.natural_width.into());
        let height = CssPixels::from_integer(facts.natural_height.into());
        return FfiNaturalSize {
            width: OptionalCssPixels::from(Some(width)),
            height: OptionalCssPixels::from(Some(height)),
            has_aspect_ratio: true,
            aspect_ratio_numerator: width,
            aspect_ratio_denominator: height,
        };
    }
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller; the image data holds an SVG image.
    let vector = unsafe { hooks::decoded_image_vector_natural_size(&mut main_thread, image_data) };
    FfiNaturalSize {
        width: OptionalCssPixels::from(vector.has_width.then(|| CssPixels::from_raw(vector.width))),
        height: OptionalCssPixels::from(vector.has_height.then(|| CssPixels::from_raw(vector.height))),
        has_aspect_ratio: vector.has_aspect_ratio,
        aspect_ratio_numerator: CssPixels::from_raw(vector.aspect_ratio_numerator),
        aspect_ratio_denominator: CssPixels::from_raw(vector.aspect_ratio_denominator),
    }
}

/// The natural size of the C++ HTML::DecodedImageData `image_data` as the image of the option of an image-set() at
/// `resolution`, which divides its width and height, or its own natural size where `resolution` is 0.
///
/// # Safety
///
/// `image_data` must be live decoded image data, and the call must be made on the main thread.
pub(crate) unsafe fn natural_size_of_image_data_at(image_data: NonNull<c_void>, resolution: f64) -> FfiNaturalSize {
    // SAFETY: Guaranteed by the caller.
    let mut natural_size = unsafe { natural_size_of_image_data(image_data) };
    // NB: A resolution of 0 marks an image that is not an option of an image-set().
    if resolution != 0.0 {
        for dimension in [&mut natural_size.width, &mut natural_size.height] {
            if dimension.has_value {
                dimension.value = CssPixels::nearest_value_for(dimension.value.to_double() / resolution);
            }
        }
    }
    natural_size
}

/// The color of the one pixel of the C++ HTML::DecodedImageData `image_data`, if it is a raster image of just the one.
///
/// # Safety
///
/// `image_data` must be live decoded image data, and the call must be made on the main thread.
pub(crate) unsafe fn single_pixel_color_of_image_data(image_data: NonNull<c_void>) -> Option<libgfx_rust::Color> {
    // SAFETY: Guaranteed by the caller.
    let facts = unsafe { facts_of(image_data) };
    // NB: The compositor moves through the frames of an animated image, so its first frame's color says nothing about
    //     the others.
    if facts.kind != DecodedImageKind::Bitmap {
        return None;
    }
    // SAFETY: The content of a raster image is its BitmapImage, which the image data keeps alive.
    unsafe { &*facts.content.cast::<BitmapImage>() }
        .color_if_single_pixel_bitmap()
        .map(libgfx_rust::Color)
}

/// What a box paints of the C++ HTML::DecodedImageData `image_data`, or nothing where there is none: the frame a raster
/// image shows, which the image keeps alive, or what tells the renderings of an SVG image apart.
///
/// # Safety
///
/// `image_data` must be null or live decoded image data, and the call must be made on the main thread.
pub(crate) unsafe fn content_of_image_data(image_data: Option<NonNull<c_void>>) -> FfiImageContent {
    let mut content = FfiImageContent {
        kind: FfiImageContentKind::None,
        vector_content_identity: 0,
        vector_has_active_view_box: false,
        frame: core::ptr::null(),
    };
    let Some(image_data) = image_data else {
        return content;
    };
    // SAFETY: Guaranteed by the caller.
    let facts = unsafe { facts_of(image_data) };
    match facts.kind {
        DecodedImageKind::Vector => {
            content.kind = FfiImageContentKind::Vector;
            content.vector_content_identity = facts.vector_content_identity.get();
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { main_thread() };
            // SAFETY: The content of an SVG image is its root element, which the image data keeps alive.
            let root = unsafe { NodeRef::from_cell(&*facts.content.cast::<NodeCell>(), &main_thread) };
            content.vector_has_active_view_box = active_view_box(&main_thread, root).is_some();
        }
        DecodedImageKind::Bitmap => {
            content.kind = FfiImageContentKind::Raster;
            // SAFETY: The content of a raster image is its BitmapImage, which the image data keeps alive.
            content.frame = unsafe { rust_bitmap_image_current_frame(&*facts.content.cast::<BitmapImage>()) };
        }
        DecodedImageKind::AnimatedBitmap => {
            content.kind = FfiImageContentKind::Raster;
            // NB: The content of an animated image is the frame the compositor animates.
            content.frame = facts.content;
        }
    }
    content
}

/// The C++ HTML::DecodedImageData that the element `element` shows in its image box, or none, and the natural size it
/// shows it at, which the current pixel density of the current request of an img element corrects. None for an
/// element that shows no image in an image box.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn shown_image_of(element: &NodeCell) -> Option<(Option<NonNull<c_void>>, FfiNaturalSize)> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let (image_data, density) = shown_image_data(unsafe { NodeRef::from_cell(element, &main_thread) })?;
    let Some(image_data) = image_data else {
        return Some((None, absent_natural_size()));
    };
    // SAFETY: The element keeps its image data alive.
    let mut natural_size = unsafe { natural_size_of_image_data(image_data) };
    if density != 1.0 {
        // https://html.spec.whatwg.org/multipage/images.html#density-corrected-intrinsic-width-and-height
        // NB: Nothing sets the preferred density-corrected dimensions of the current request, which stay null.
        for dimension in [&mut natural_size.width, &mut natural_size.height] {
            if dimension.has_value {
                dimension.value = CssPixels::nearest_value_for(dimension.value.to_double() / f64::from(density));
            }
        }
    }
    Some((Some(image_data), natural_size))
}

/// The C++ HTML::DecodedImageData that the element `element` shows in its image box, or null, without the natural size
/// it shows it at, which can take a style update of the document of an SVG image to find.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_element_shown_image_data(element: &NodeCell) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    shown_image_data(unsafe { NodeRef::from_cell(element, &main_thread) })
        .and_then(|(image_data, _)| image_data)
        .map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// How the element `element` fits the image it shows into its box, as the align and meet-or-slice of a
/// ‘preserveAspectRatio’, which only an SVG image element lets authors change.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn shown_image_preserve_aspect_ratio(element: &NodeCell) -> (u8, u8) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    if unsafe { NodeRef::from_cell(element, &main_thread) }.class_id() != NodeClassId::SVGImageElement {
        return (crate::svg::view_box::ALIGN_X_MID_Y_MID, crate::svg::view_box::MEET);
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { crate::svg::view_box::preserve_aspect_ratio_of(element) }
}
