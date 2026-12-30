/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The image an element shows in its image box: the image of the current request of an img element, or the image of
//! the shared resource request of an image button, an SVG image element, or an object or embed element.

use crate::dom::bindings;
use crate::dom::box_description::dom_node_of_row;
use crate::dom::entry_node::EntryNode;
use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use liburl_rust::Url;

use crate::bindings_hooks::bindings_hooks;
use crate::css::css_pixels::CssPixels;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::replaced_content::record_replaced_content_input;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::trace::WrappableMember;
use crate::html::animated_image::AnimatedImage;
use crate::html::bitmap_image::BitmapImage;
use crate::html::decoded_image::{
    DecodedImageDataRef, DecodedImageKind, SHARED_RESOURCE_REQUEST_FACTS_OFFSET,
    SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET, SHARED_RESOURCE_REQUEST_STATE_FETCHING,
    SHARED_RESOURCE_REQUEST_STATE_NEW,
};
use crate::html::image_hooks::{self, ImageElementFetchEnd};
use crate::html::{embed, html_video_element, image_button, object};
use crate::layout::node_data::NodeSlotId;
use crate::layout::used_values::OptionalCssPixels;
use crate::painting::drawn_image::DrawnImage;
use crate::painting::host::FfiNaturalSize;
use crate::painting::image_content::ImageContent;
use crate::painting::paint_changes::queue_shown_image_paint_facts;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::{MainThread, OnMainThread};
use crate::svg::svg_svg_element::active_view_box;
use crate::svg::{svg_fe_image_element, svg_image_element};

crate::stage::main_thread_ffi_entries!(without_host);

/// A live shared resource request, see Bindings/Rust/src/html/shared_resource_request.rs. The stack keeps it alive, and
/// so does what traces the reference.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct SharedResourceRequestRef(NonNull<c_void>);

impl SharedResourceRequestRef {
    /// # Safety
    ///
    /// `cell` must be the cell of a live shared resource request.
    pub unsafe fn from_cell(cell: NonNull<c_void>) -> Self {
        Self(cell)
    }

    /// The start of the cell of the live request.
    pub fn cell(self) -> NonNull<c_void> {
        self.0
    }

    /// The decoded image data of the request, if it has loaded.
    pub(crate) fn image_data(self) -> Option<DecodedImageDataRef> {
        // SAFETY: The facts of a shared resource request start with its image data, or null.
        unsafe {
            self.0
                .cast::<u8>()
                .add(SHARED_RESOURCE_REQUEST_FACTS_OFFSET)
                .cast::<Option<DecodedImageDataRef>>()
                .read()
        }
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

    /// The decoded image data of the resource request, if it has loaded.
    pub(crate) fn image_data(&self) -> Option<DecodedImageDataRef> {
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
    image_data: Option<DecodedImageDataRef>,
) {
    if let Some(image_data) = image_data {
        // SAFETY: Guaranteed by the caller.
        unsafe { (bindings_hooks().images.register_client)(element.cell(), registered, image_data) };
    }
}

/// Unregisters `element` from what `registered`, which it keeps, remembers.
pub(super) fn unregister_image_client(element: NodeRef, registered: &Cell<usize>) {
    // SAFETY: The element is the one that registered.
    unsafe { (bindings_hooks().images.unregister_client)(element.cell(), registered) };
}

/// Whether `element` shows the image of a shared resource request in its image box, and the request if it has one.
fn shown_resource_request(element: NodeRef) -> Option<Option<SharedResourceRequestRef>> {
    match element.class_id() {
        NodeClassId::SVGImageElement => Some(svg_image_element::resource_request(element)),
        NodeClassId::HTMLEmbedElement => Some(embed::resource_request(element)),
        NodeClassId::HTMLObjectElement => Some(object::resource_request(element)),
        NodeClassId::HTMLInputElement => Some(image_button::resource_request(element)),
        _ => None,
    }
}

/// The shared resource request of `document` for `url` with the crossorigin state `cors_setting`, which is
/// created if the document has none.
pub(crate) fn shared_resource_request_for_url(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    url: &Url,
    cors_setting: u8,
) -> SharedResourceRequestRef {
    (image_hooks::hooks(main_thread).shared_resource_requests.for_url)(document.cell(), url, cors_setting)
}

/// Fetches the image of `request` for `element`, which keeps it alive, unless something has already. Once the fetch
/// ends, or right away if it has, image_fetch_ended() tells the element with `fetch_id`.
pub(crate) fn fetch_image(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    request: SharedResourceRequestRef,
    fetch_id: u64,
) {
    (image_hooks::hooks(main_thread).shared_resource_requests.fetch_image)(element.cell(), request, fetch_id);
}

/// Runs the steps of `element` for the end of the fetch `fetch_id` of an image, see fetch_image().
pub fn image_fetch_ended(cx: impl OnMainThread, element: &NodeCell, fetch_id: u64, fetch_end: ImageElementFetchEnd) {
    let (mut main_thread, element) = bindings::main_thread_and_node(cx, element);
    let main_thread = &mut main_thread;
    match element.class_id() {
        NodeClassId::HTMLInputElement => image_button::image_fetch_ended(main_thread, element, fetch_end),
        NodeClassId::HTMLObjectElement => object::image_fetch_ended(main_thread, element, fetch_end),
        NodeClassId::HTMLEmbedElement => embed::image_fetch_ended(main_thread, element, fetch_id, fetch_end),
        NodeClassId::HTMLVideoElement => {
            html_video_element::poster_fetch_ended(main_thread, element, fetch_id, fetch_end);
        }
        NodeClassId::SVGImageElement => svg_image_element::fetch_ended(main_thread, element, fetch_id, fetch_end),
        NodeClassId::SVGFEImageElement => svg_fe_image_element::fetch_ended(main_thread, element, fetch_end),
        class => unreachable!("{class:?} fetches no image"),
    }
}

/// Prunes the shared resource requests and the list of available images of `document`.
pub(crate) fn prune_image_caches(main_thread: &mut MainThread<'_>, document: NodeRef) {
    (image_hooks::hooks(main_thread)
        .shared_resource_requests
        .prune_image_caches)(document.cell());
}

/// The decoded image data that `element` shows in its image box, or none, and the pixel density it shows the image at:
/// the current pixel density of the current request of an img element, and 1 for any other image. None for an element
/// that shows no image in an image box.
pub(crate) fn shown_image_data(element: NodeRef) -> Option<(Option<DecodedImageDataRef>, f32)> {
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
) -> Option<DecodedImageDataRef> {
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

impl DecodedImageDataRef {
    pub(crate) fn natural_size(self) -> FfiNaturalSize {
        let facts = self.facts();
        if facts.kind == DecodedImageKind::Vector {
            // SAFETY: Whoever has image data is on the main thread.
            let mut main_thread = unsafe { main_thread() };
            return (image_hooks::hooks(&mut main_thread).vector_image_natural_size)(self);
        }
        let width = CssPixels::from_integer(facts.natural_width.into());
        let height = CssPixels::from_integer(facts.natural_height.into());
        FfiNaturalSize {
            width: Some(width).into(),
            height: Some(height).into(),
            has_aspect_ratio: true,
            aspect_ratio_numerator: width,
            aspect_ratio_denominator: height,
        }
    }

    /// The natural size of the image data as the image of the option of an image-set() at `resolution`, which divides
    /// its width and height, or its own natural size where `resolution` is 0.
    pub(crate) fn natural_size_at(self, resolution: f64) -> FfiNaturalSize {
        let mut natural_size = self.natural_size();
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

    /// The natural width and height of the image data, where it has both.
    pub fn natural_dimensions(self) -> Option<(f64, f64)> {
        let FfiNaturalSize { width, height, .. } = self.natural_size();
        (width.has_value && height.has_value).then(|| (width.value.to_double(), height.value.to_double()))
    }

    /// The color of the one pixel of the image data, if it is a raster image of just the one.
    pub(crate) fn single_pixel_color(self) -> Option<libgfx_rust::Color> {
        // NB: The compositor moves through the frames of an animated image, so its first frame's color says nothing
        //     about the others.
        self.bitmap_image()?
            .color_if_single_pixel_bitmap()
            .map(libgfx_rust::Color)
    }

    /// What a box paints of the image data.
    pub(crate) fn content(self) -> ImageContent {
        let facts = self.facts();
        let frame = match facts.kind {
            DecodedImageKind::Vector => {
                // SAFETY: Whoever has image data is on the main thread.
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
}

/// The decoded image data of the poster frame of the video element `video`, if it has one.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub(crate) unsafe fn poster_frame_of(video: &NodeCell) -> Option<DecodedImageDataRef> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    html_video_element::poster_frame(NodeRef::from_cell(video, &main_thread))
}

/// The C++ HTML::DecodedImageData that the element `element` shows in its image box, or none, and the natural size it
/// shows it at, which the current pixel density of the current request of an img element corrects. None for an
/// element that shows no image in an image box.
pub(crate) fn shown_image(element: NodeRef) -> Option<(Option<DecodedImageDataRef>, FfiNaturalSize)> {
    let (image_data, density) = shown_image_data(element)?;
    let Some(image_data) = image_data else {
        return Some((None, absent_natural_size()));
    };
    let mut natural_size = image_data.natural_size();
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
        .map_or(core::ptr::null_mut(), |image_data| image_data.cell().as_ptr())
}

/// How the element `element` fits the image it shows into its box, as the align and meet-or-slice of a
/// ‘preserveAspectRatio’, which only an SVG image element lets authors change.
pub(crate) fn shown_image_preserve_aspect_ratio(element: NodeRef) -> (u8, u8) {
    if element.class_id() != NodeClassId::SVGImageElement {
        return (crate::svg::view_box::ALIGN_X_MID_Y_MID, crate::svg::view_box::MEET);
    }
    // SAFETY: The element is live, and whoever has a node is on the main thread.
    unsafe { crate::svg::view_box::preserve_aspect_ratio_of(element.cell()) }
}

/// Publishes the image that the box of `element` paints.
pub(crate) fn push_shown_image_paint_facts(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if !element.cpp_flags().has_layout_box() {
        return;
    }
    if let (Some(node), Some(host)) = (
        element.style_node_id(),
        layout_node_arena_host(element.document(), false),
    ) {
        queue_shown_image_paint_facts(host, node, element);
    }
    request_document_repaint(main_thread, element.document(), DisplayListInvalidation::PaintCommands);
}

/// Tells `element`, a client of the image data that it shows, that the image data changed.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_element_shown_image_changed(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    if element.class_id() == NodeClassId::HTMLVideoElement {
        html_video_element::poster_frame_changed(&mut main_thread, element);
        return;
    }
    // NB: An SVG image works out its natural size again after it redraws itself or changes color scheme, while that of
    //     a raster image stays.
    let image_data = shown_image_data(element).and_then(|(image_data, _)| image_data);
    if image_data.is_none_or(|image_data| image_data.facts().kind == DecodedImageKind::Vector) {
        record_replaced_content_input(&mut main_thread, element);
    }
    push_shown_image_paint_facts(&mut main_thread, element);
}
