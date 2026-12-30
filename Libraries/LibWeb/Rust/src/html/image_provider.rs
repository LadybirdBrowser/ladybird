/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image an element shows in its image box: the image of the current request of an img element, or the image of
//! the shared resource request of an image button, an SVG image element, or an object or embed element.

use crate::dom::box_description::dom_node_of_row;
use crate::dom::entry_node::EntryNode;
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
use crate::html::animated_image::AnimatedImage;
use crate::html::bitmap_image::{BitmapImage, bitmap_image_of};
use crate::html::decoded_image::{
    DecodedImageKind, SHARED_RESOURCE_REQUEST_FACTS_OFFSET, SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET,
    SHARED_RESOURCE_REQUEST_STATE_FETCHING, SHARED_RESOURCE_REQUEST_STATE_NEW, facts_of,
};
use crate::html::{embed, html_video_element, image_button, object};
use crate::layout::node_data::NodeSlotId;
use crate::layout::used_values::OptionalCssPixels;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::host::FfiNaturalSize;
use crate::painting::image_content::ImageContent;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::svg::svg_image_element;
use crate::svg::svg_svg_element::active_view_box;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    fn web_html_shared_resource_request_for_url(
        document: RawNodeRef,
        url: *const c_void,
        cors_setting: u8,
    ) -> SharedResourceRequestRef;
    /// Registers `element` as a client of `image_data`, if it is not null, and remembers that in `registered`.
    fn web_html_register_image_client(element: RawNodeRef, registered: *mut usize, image_data: *mut c_void);
    /// Unregisters `element` from what `registered` remembers.
    fn web_html_unregister_image_client(element: RawNodeRef, registered: *mut usize);
}

/// A live HTML::SharedResourceRequest. The stack keeps it alive, and so does what traces the reference.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct SharedResourceRequestRef(NonNull<c_void>);

impl SharedResourceRequestRef {
    /// The start of the cell of the live request.
    pub fn cell(self) -> NonNull<c_void> {
        self.0
    }

    /// The decoded image data of the request, if it has loaded.
    pub(crate) fn image_data(self) -> Option<NonNull<c_void>> {
        // SAFETY: The facts of a shared resource request start with its image data.
        NonNull::new(unsafe {
            self.0
                .cast::<u8>()
                .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET)
                .cast::<*mut c_void>()
                .read()
        })
    }

    fn state(self) -> u8 {
        // SAFETY: The facts of a shared resource request hold its state at the offset.
        unsafe {
            self.0
                .cast::<u8>()
                .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET + SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET)
                .read()
        }
    }

    pub(crate) fn is_fetching(self) -> bool {
        self.state() == SHARED_RESOURCE_REQUEST_STATE_FETCHING
    }
}

/// A field that holds a shared resource request, or null, laid out as C++'s GC::Member.
#[derive(Default, Trace)]
#[repr(transparent)]
pub(crate) struct SharedResourceRequestMember(WrappableMember);

impl SharedResourceRequestMember {
    pub(crate) const fn null() -> Self {
        Self(WrappableMember::null())
    }

    pub(crate) fn get(&self) -> Option<SharedResourceRequestRef> {
        self.0.get().map(SharedResourceRequestRef)
    }

    pub(crate) fn set(&self, request: SharedResourceRequestRef) {
        self.0.set(request.0);
    }

    pub(crate) fn clear(&self) {
        self.0.clear();
    }
}

/// The image that an element which keeps its state in Rust shows: that of a shared resource request.
#[derive(Default)]
pub(crate) struct ElementImage {
    /// The request whose image the element shows, or null.
    resource_request: SharedResourceRequestMember,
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
    pub(crate) fn resource_request(&self) -> Option<SharedResourceRequestRef> {
        self.resource_request.get()
    }

    /// The C++ HTML::DecodedImageData of the resource request, if it has loaded.
    pub(crate) fn image_data(&self) -> Option<NonNull<c_void>> {
        self.resource_request()?.image_data()
    }

    /// Replaces the resource request of `element`, whose image this is.
    pub(crate) fn set_resource_request(&self, element: NodeRef, resource_request: Option<SharedResourceRequestRef>) {
        self.unregister_client(element);
        match resource_request {
            Some(resource_request) => self.resource_request.set(resource_request),
            None => self.resource_request.clear(),
        }
    }

    /// Registers `element`, whose image this is, as a client of the image data, until it has another resource request or
    /// its finalizer calls unregister_client().
    pub(crate) fn register_client(&self, element: NodeRef) {
        // SAFETY: The element is live, and unregisters before it dies.
        unsafe { register_image_client(element, &self.registered_image_data, self.image_data()) };
    }

    pub(crate) fn unregister_client(&self, element: NodeRef) {
        unregister_image_client(element, &self.registered_image_data);
    }
}

/// Registers `element` as a client of `image_data`, if there is any, and remembers that in `registered`, which the
/// element keeps.
///
/// # Safety
///
/// The element must call unregister_image_client() with `registered` before it dies.
pub(super) unsafe fn register_image_client(
    element: NodeRef,
    registered: &Cell<usize>,
    image_data: Option<NonNull<c_void>>,
) {
    let image_data = image_data.map_or(core::ptr::null_mut(), NonNull::as_ptr);
    // SAFETY: Guaranteed by the caller.
    unsafe { web_html_register_image_client(element, registered.as_ptr(), image_data) };
}

/// Unregisters `element` from what `registered`, which it keeps, remembers.
pub(super) fn unregister_image_client(element: NodeRef, registered: &Cell<usize>) {
    // SAFETY: The element is the one that registered.
    unsafe { web_html_unregister_image_client(element, registered.as_ptr()) };
}

/// Whether `element` shows the image of a shared resource request in its image box, and the C++
/// HTML::SharedResourceRequest if it has one.
fn shown_resource_request(element: NodeRef) -> Option<Option<SharedResourceRequestRef>> {
    match element.class_id() {
        NodeClassId::SVGImageElement => Some(svg_image_element::resource_request(element)),
        NodeClassId::HTMLEmbedElement => Some(embed::resource_request(element)),
        NodeClassId::HTMLObjectElement => Some(object::resource_request(element)),
        NodeClassId::HTMLInputElement => Some(image_button::resource_request(element)),
        _ => None,
    }
}

/// The C++ HTML::SharedResourceRequest of `document` for `url` with the crossorigin state `cors_setting`, which is
/// created if the document has none.
pub(crate) fn shared_resource_request_for_url(
    document: NodeRef,
    url: &Url,
    cors_setting: u8,
) -> SharedResourceRequestRef {
    let url = RustUrl::from_url(url);
    // SAFETY: The document is live, and the URL lives for the call.
    unsafe { web_html_shared_resource_request_for_url(document, (&raw const url).cast(), cors_setting) }
}

/// The decoded image data that `element` shows in its image box, or none, and the pixel density it shows the image at:
/// the current pixel density of the current request of an img element, and 1 for any other image. None for an element
/// that shows no image in an image box.
pub(crate) fn shown_image_data(element: NodeRef) -> Option<(Option<NonNull<c_void>>, f32)> {
    if element.class_id() == NodeClassId::HTMLImageElement {
        return Some(crate::html::image::current_image_data(element));
    }
    let image_data = shown_resource_request(element)?.and_then(SharedResourceRequestRef::image_data);
    Some((image_data, 1.0))
}

/// The decoded image data that the box of the row `row` of the layout of `document`, whose host is `host`, shows, or
/// none: that of the generated content the box owns, if any, or else that of the element the box stands for.
pub(crate) fn image_data_shown_by_box(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    row: NodeSlotId,
) -> Option<NonNull<c_void>> {
    if let Some(image_data) = host.host_tables().with_owned_image(row, |image| image.image_data()) {
        return image_data;
    }
    let element = dom_node_of_row(main_thread, document, &host.fresh_rows(read), row)?;
    if element.class_id() == NodeClassId::HTMLVideoElement {
        return html_video_element::shown_poster_frame(element);
    }
    shown_image_data(element)?.0
}

/// Whether `element` shows the image of a shared resource request that has not finished fetching yet, as a freshly
/// created request that has not started fetching counts too.
pub(crate) fn shared_resource_request_is_pending(element: NodeRef) -> bool {
    let Some(request) = shown_resource_request(element).flatten() else {
        return false;
    };
    matches!(
        request.state(),
        SHARED_RESOURCE_REQUEST_STATE_NEW | SHARED_RESOURCE_REQUEST_STATE_FETCHING
    )
}

/// A natural size none of whose parts are there.
pub(crate) fn absent_natural_size() -> FfiNaturalSize {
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
    // NB: The compositor moves through the frames of an animated image, so its first frame's color says nothing about
    //     the others.
    // SAFETY: Guaranteed by the caller.
    unsafe { bitmap_image_of(image_data) }?
        .color_if_single_pixel_bitmap()
        .map(libgfx_rust::Color)
}

/// What a box paints of the C++ HTML::DecodedImageData `image_data`, or nothing where there is none.
///
/// # Safety
///
/// `image_data` must be null or live decoded image data, and the call must be made on the main thread.
pub(crate) unsafe fn content_of_image_data(image_data: Option<NonNull<c_void>>) -> ImageContent {
    let Some(image_data) = image_data else {
        return ImageContent::None;
    };
    // SAFETY: Guaranteed by the caller.
    let facts = unsafe { facts_of(image_data) };
    let frame = match facts.kind {
        DecodedImageKind::Vector => {
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { main_thread() };
            // SAFETY: The content of an SVG image is its root element, which the image data keeps alive.
            let root = unsafe { NodeRef::from_cell(&*facts.content.cast::<NodeCell>(), &main_thread) };
            return ImageContent::Vector {
                image: crate::css::style::scope_sheets::layout_node_arena_host(root.document(), true)
                    .expect("an SVG image's document has a layout node arena once asked for")
                    .shown_vector_image(),
                has_active_view_box: active_view_box(&main_thread, root).is_some(),
            };
        }
        DecodedImageKind::Bitmap => {
            // SAFETY: The content of a raster image is its BitmapImage, which the image data keeps alive.
            let image = unsafe { &*facts.content.cast::<BitmapImage>() };
            if let Some(still_image) = image.still_image() {
                return ImageContent::Raster(DrawnImage::Encoded(still_image.clone()));
            }
            image.ensure_frame()
        }
        DecodedImageKind::AnimatedBitmap => {
            // SAFETY: The content of an animated image is its AnimatedImage, which the image data keeps alive.
            let image = unsafe { &*facts.content.cast::<AnimatedImage>() };
            return ImageContent::Raster(DrawnImage::Encoded(image.image().clone()));
        }
    };
    // SAFETY: The image data keeps the frame alive for the call.
    unsafe { ImageContent::of_frame(frame) }
}

/// The C++ HTML::DecodedImageData of the poster frame of the video element `video`, if it has one.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn poster_frame_of(video: &NodeCell) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    html_video_element::poster_frame(NodeRef::from_cell(video, &main_thread))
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
    let (image_data, density) = shown_image_data(NodeRef::from_cell(element, &main_thread))?;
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
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_element_shown_image_data(element: EntryNode<'_>) -> *mut c_void {
    let (_, element) = element.enter();
    shown_image_data(element)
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
    if NodeRef::from_cell(element, &main_thread).class_id() != NodeClassId::SVGImageElement {
        return (crate::svg::view_box::ALIGN_X_MID_Y_MID, crate::svg::view_box::MEET);
    }
    // SAFETY: Guaranteed by the caller.
    unsafe { crate::svg::view_box::preserve_aspect_ratio_of(element) }
}
