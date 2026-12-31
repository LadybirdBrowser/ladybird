/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Decoded image data: what an image request, a CSS image or any other user of a fetched image shows, which its clients
//! register with to hear when it changes.
//! https://html.spec.whatwg.org/multipage/images.html#img-req-data
//!
//! C++ names the cell as HTML::DecodedImageData, a GC::ForeignCell, and reads the facts at the start of it without a
//! call, see libweb_rust's html::decoded_image. The image is one of three kinds:
//!
//! - A raster image whose frame the main thread keeps, whose policy is libweb_rust's html::bitmap_image.
//! - An animated raster image, which the compositor moves through by itself, see libweb_rust's html::animated_image. The
//!   display lists stay the same as the image advances, and the main thread only starts and stops the animation.
//! - An SVG image, whose document C++ lays out and records at the sizes the image is drawn at. What it rendered is kept
//!   here, by size, until the document asks for a new frame.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use libcompositing_rust::css_pixels::CssPixels;
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libgc_api::WeakImpl;
use libgc_api::capi::GCWeakImpl;
use libgfx_rust::image_frame::ImageFrameHandle;
use libimagedecoderclient_rust::client::DecodedImage;
use libimagedecoderclient_rust::image::IntSize;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, ExternalMemorySize, Gc, Trace, Visitor, Vm};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::bindings::{
    OnMainThreadByContract, svg_element_has_active_view_box, svg_element_view_box_size, svg_image_forget_renderings,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::animated_image::AnimatedImage;
use libweb_rust::html::bitmap_image::{self, BitmapImage};
use libweb_rust::html::decoded_image::{
    AnimatedImageFactsForTesting, DECODED_IMAGE_DATA_FACTS_OFFSET, DecodedImageDataFacts, DecodedImageDataRef,
    DecodedImageKind, DocumentStateChange, ImageClients, VectorImagePaint, VectorSizing,
};
use libweb_rust::html::image_hooks::{FfiNaturalSize, FfiVectorImageKey};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::deferred_invoke;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;

unsafe extern "C" {
    /// A new DOM::DocumentObserver of the document, which tells the cell when the document becomes active or inactive,
    /// or visible or hidden, through web_rust_decoded_image_data_document_state_changed().
    fn web_html_decoded_image_data_observe_document(
        document: NonNull<c_void>,
        cell: NonNull<c_void>,
    ) -> NonNull<c_void>;
    /// Decodes the SVG image at `url` whose file has the bytes, and calls `on_decoded` with it, or with none if that
    /// failed. Destroys the context once nothing calls it anymore.
    fn web_svg_decode_image(
        document: *mut c_void,
        url: &RustUrl,
        bytes: ak::Span<'_, u8>,
        context: NonNull<c_void>,
        on_decoded: unsafe extern "C" fn(NonNull<c_void>, Option<DecodedImageDataRef>),
        destroy_context: unsafe extern "C" fn(NonNull<c_void>),
    );
    /// Gives the compositor of the document's page, if it has one, a channel of its own to the image decoder of the agent.
    fn web_html_connect_compositor_to_image_decoder(document: *mut c_void);
    /// Whether the document of the DOM::DocumentObserver is fully active and visible.
    fn web_html_decoded_image_data_document_is_fully_active_and_visible(observer: NonNull<c_void>) -> bool;

    /// The sizing of the SVG image whose root element is `root`, from its style.
    fn web_svg_image_sizing(root: NonNull<c_void>, sizing: &mut VectorSizing);
    /// The host of the document of the SVG image, if it keeps a rendering of the image for the key already.
    fn web_svg_image_kept_rendering(
        root: NonNull<c_void>,
        css_width: i32,
        css_height: i32,
        raster_scale: f32,
        color_scheme: u8,
    ) -> *const c_void;
    /// Has the document of the SVG image lay the image out and record it for the key, after it takes in a color scheme
    /// that changed, and answers its host, which keeps the rendering, or null where the image has nothing to show.
    fn web_svg_image_render(
        root: NonNull<c_void>,
        css_width: i32,
        css_height: i32,
        raster_scale: f32,
        color_scheme: u8,
        color_scheme_changed: bool,
    ) -> *const c_void;
    /// Rasterizes the rendering for the key that `host` keeps into a new Gfx::DecodedImageFrame of the size, allocated
    /// with new for the caller to take over, or null.
    fn web_svg_image_rasterize(
        root: NonNull<c_void>,
        host: *const c_void,
        css_width: i32,
        css_height: i32,
        color_scheme: u8,
        width: i32,
        height: i32,
    ) -> *mut c_void;
    /// Continues the animations of the document of the SVG image, which pause while it has no clients.
    fn web_svg_image_continue_animations(root: NonNull<c_void>);
    /// Tears down the layout tree of the document of an SVG image that dies.
    fn web_svg_image_tear_down(root: NonNull<c_void>);
}

/// What the cell holds for an animated raster image.
struct AnimatedBitmap {
    /// What the facts name.
    image: Rc<AnimatedImage>,
    document_observer: OnceCell<CppCell>,
    should_start_animation_on_client_registration: Cell<bool>,
}

/// A frame an SVG image was rendered into.
struct RenderedFrame {
    size: (i32, i32),
    color_scheme: u8,
    frame: ImageFrameHandle,
}

/// What the cell holds for an SVG image.
struct Vector {
    /// The SVG::SVGSVGElement at the root of the image's document, which the facts name.
    root: CppCell,
    natural_size: Cell<Option<FfiNaturalSize>>,
    rendered_frames: RefCell<Vec<RenderedFrame>>,
    /// The scheme the image's document answers `prefers-color-scheme` with: the used scheme of what last drew it.
    color_scheme: Cell<u8>,
    is_recording_display_list: Cell<bool>,
    has_pending_client_notification: Cell<bool>,
}

enum Content {
    Bitmap(Rc<BitmapImage>),
    AnimatedBitmap(Box<AnimatedBitmap>),
    Vector(Box<Vector>),
}

#[repr(C)]
pub(crate) struct DecodedImageData {
    // NB: The first field, at DECODED_IMAGE_DATA_FACTS_OFFSET, so that C++ reads it.
    facts: DecodedImageDataFacts,
    clients: Rc<ImageClients>,
    content: Content,
}

const _: () = assert!(
    EmbedderCell::<DecodedImageData>::VALUE_OFFSET + core::mem::offset_of!(DecodedImageData, facts)
        == DECODED_IMAGE_DATA_FACTS_OFFSET
);

// SAFETY: Visits every cell that the content keeps alive: the document observer of an animated image, and the root
//         element of an SVG image, which keeps its document alive. Visiting the root keeps it where it is, so the facts
//         can name it.
unsafe impl Trace for Content {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        match self {
            Content::Bitmap(_) => {}
            Content::AnimatedBitmap(animated) => animated.document_observer.trace(visitor),
            Content::Vector(vector) => vector.root.trace(visitor),
        }
    }
}

// SAFETY: Visits every cell that the image data keeps alive, all of which its content holds.
unsafe impl Trace for DecodedImageData {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.content.trace(visitor);
    }
}

impl ExternalMemorySize for DecodedImageData {
    fn external_memory_size(&self) -> usize {
        match &self.content {
            Content::Bitmap(image) => image.external_memory_size(),
            Content::AnimatedBitmap(animated) => animated.image.external_memory_size(),
            Content::Vector(vector) => {
                let frames = vector.rendered_frames.borrow();
                frames.iter().fold(
                    frames.capacity() * core::mem::size_of::<RenderedFrame>(),
                    |size, rendered| size.saturating_add(rendered.frame.size_in_bytes()),
                )
            }
        }
    }
}

unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: LibGC passes a cell of the class that it found dead, while it is still intact.
    let data = unsafe { &*cell.cast::<EmbedderCell<DecodedImageData>>() };
    // NB: Clients that die along with the image data cannot unregister from it, since their weak pointers to it are
    //     cleared first, and a notification that is still to come must not reach them.
    data.clients.clear();
    match &data.content {
        Content::Bitmap(image) => image.finalize(),
        Content::AnimatedBitmap(_) => {}
        // SAFETY: The root element is intact while the cell is.
        Content::Vector(vector) => unsafe { web_svg_image_tear_down(vector.root.non_null()) },
    }
}

static DECODED_IMAGE_DATA_CLASS: EmbedderClass<DecodedImageData> =
    EmbedderClass::new_with_external_memory_size("DecodedImageData").with_finalize(finalize);

impl EmbedderValue for DecodedImageData {
    const CLASS: &'static EmbedderClass<Self> = &DECODED_IMAGE_DATA_CLASS;
}

pub(crate) type DataRef = Gc<EmbedderCell<DecodedImageData>>;

fn facts(kind: DecodedImageKind, natural_size: (i32, i32), content: *const c_void) -> DecodedImageDataFacts {
    DecodedImageDataFacts {
        kind,
        is_cors_cross_origin: Cell::new(false),
        has_clients: Cell::new(false),
        natural_width: natural_size.0,
        natural_height: natural_size.1,
        content,
    }
}

/// C++'s lroundf(), which rounds half away from zero, as an int.
fn rounded(value: f32) -> i32 {
    value.round() as i32
}

/// The size of the raster of an SVG image's rendering for the key, as its CSS size at its raster scale.
fn raster_size_of(key: FfiVectorImageKey) -> (i32, i32) {
    (
        rounded(key.css_width.to_float() * key.raster_scale).max(1),
        rounded(key.css_height.to_float() * key.raster_scale).max(1),
    )
}

impl Vector {
    fn root(&self) -> NonNull<c_void> {
        self.root.non_null()
    }

    // https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS
    fn natural_size(&self) -> FfiNaturalSize {
        if let Some(natural_size) = self.natural_size.get() {
            return natural_size;
        }
        let mut sizing = VectorSizing::default();
        // SAFETY: The root element is live.
        unsafe { web_svg_image_sizing(self.root(), &mut sizing) };
        let width = sizing.has_width.then(|| CssPixels::from_raw(sizing.width));
        let height = sizing.has_height.then(|| CssPixels::from_raw(sizing.height));
        let zero = CssPixels::default();
        let aspect_ratio = width
            .zip(height)
            .filter(|&(width, height)| width > zero && height > zero)
            .or_else(|| {
                // SAFETY: The root element is live, and the image is sized on the main thread.
                let view_box = unsafe {
                    svg_element_view_box_size(OnMainThreadByContract::new(), self.root().cast::<NodeCell>().as_ref())
                };
                view_box
                    .map(|(width, height)| {
                        (
                            CssPixels::nearest_value_for(width),
                            CssPixels::nearest_value_for(height),
                        )
                    })
                    .filter(|&(width, height)| width != zero && height != zero)
            });
        let (aspect_ratio_numerator, aspect_ratio_denominator) = aspect_ratio.unwrap_or_default();
        let natural_size = FfiNaturalSize {
            width: width.into(),
            height: height.into(),
            has_aspect_ratio: aspect_ratio.is_some(),
            aspect_ratio_numerator,
            aspect_ratio_denominator,
        };
        // NB: The style flush of the sizing may clear this cache through a frame request, so the result is stored only
        //     after it.
        self.natural_size.set(Some(natural_size));
        natural_size
    }

    /// Has the image's document keep a rendering of the image for `key`, laid out at the key's CSS size and recorded at
    /// its CSS size times its raster scale, and answers the document's host, which keeps it, or null where the image has
    /// nothing to show.
    fn render_at_scale(&self, key: FfiVectorImageKey) -> *const c_void {
        let FfiVectorImageKey {
            css_width,
            css_height,
            raster_scale,
            color_scheme,
        } = key;
        // SAFETY: The root element is live.
        let host = unsafe {
            web_svg_image_kept_rendering(
                self.root(),
                css_width.raw_value(),
                css_height.raw_value(),
                raster_scale,
                color_scheme,
            )
        };
        if !host.is_null() {
            return host;
        }

        // `prefers-color-scheme` inside the image answers with the embedding element's used scheme, so the media query
        // has to be evaluated again whenever that differs from the last recording.
        let color_scheme_changed = self.color_scheme.get() != color_scheme;
        if color_scheme_changed {
            self.color_scheme.set(color_scheme);
            self.natural_size.set(None);
        }

        // NB: Recording the image can itself request a frame through its document, which must not invalidate what is
        //     being rendered.
        self.is_recording_display_list.set(true);
        // SAFETY: The root element is live.
        let host = unsafe {
            web_svg_image_render(
                self.root(),
                css_width.raw_value(),
                css_height.raw_value(),
                raster_scale,
                color_scheme,
                color_scheme_changed,
            )
        };
        self.is_recording_display_list.set(false);
        host
    }

    fn current_frame(&self, size: (i32, i32), color_scheme: u8) -> Option<ImageFrameHandle> {
        if size.0 <= 0 || size.1 <= 0 {
            return None;
        }
        if let Some(rendered) = self
            .rendered_frames
            .borrow()
            .iter()
            .find(|rendered| rendered.size == size && rendered.color_scheme == color_scheme)
        {
            return Some(rendered.frame.clone());
        }

        let key = FfiVectorImageKey {
            css_width: CssPixels::from_integer(i64::from(size.0)),
            css_height: CssPixels::from_integer(i64::from(size.1)),
            raster_scale: 1.0,
            color_scheme,
        };
        let host = self.render_at_scale(key);
        if host.is_null() {
            return None;
        }
        // SAFETY: The root element and the host are live.
        let frame = unsafe {
            web_svg_image_rasterize(
                self.root(),
                host,
                key.css_width.raw_value(),
                key.css_height.raw_value(),
                key.color_scheme,
                size.0,
                size.1,
            )
        };
        if frame.is_null() {
            return None;
        }
        // SAFETY: C++ allocated the frame with new for this to take over.
        let frame = unsafe { ImageFrameHandle::adopt(frame) };
        // Prevent the cache from growing too big.
        // FIXME: Evict least used entries.
        let mut frames = self.rendered_frames.borrow_mut();
        if frames.len() > 10 {
            frames.remove(0);
        }
        frames.push(RenderedFrame {
            size,
            color_scheme,
            frame: frame.clone(),
        });
        Some(frame)
    }

    fn image_paint(
        &self,
        dest_size: (f32, f32),
        accumulated_scale: (f32, f32),
        color_scheme: u8,
    ) -> Option<VectorImagePaint> {
        // The destination rect is in the recording's local units, which the visual context chain may magnify
        // arbitrarily (an SVG viewport's user units, a CSS transform); the raster resolution follows the accumulated
        // on-screen scale so the replayed content stays sharp.
        const MAXIMUM_RASTER_DIMENSION: i32 = 16384;
        let raster_dimension = |local_size: f32, scale: f32| {
            let scale = if scale > 0.0 { scale } else { 1.0 };
            rounded(local_size * scale).clamp(1, MAXIMUM_RASTER_DIMENSION)
        };
        let raster_size = (
            raster_dimension(dest_size.0, accumulated_scale.0),
            raster_dimension(dest_size.1, accumulated_scale.1),
        );

        // A document with an active viewBox renders the same proportions at any viewport, so it lays out directly at the
        // raster size and its recorded coordinates land on the raster's pixel grid exactly. Without one, the layout
        // viewport determines the content's proportions, so layout happens at the local size and only the raster
        // resolution follows the scale.
        // SAFETY: The root element is live, and the image paints on the main thread.
        let has_active_view_box = unsafe {
            svg_element_has_active_view_box(OnMainThreadByContract::new(), self.root().cast::<NodeCell>().as_ref())
        };
        let (key, list_size) = if has_active_view_box {
            let key = FfiVectorImageKey {
                css_width: CssPixels::from_integer(i64::from(raster_size.0)),
                css_height: CssPixels::from_integer(i64::from(raster_size.1)),
                raster_scale: 1.0,
                color_scheme,
            };
            (key, raster_size)
        } else {
            let maximum = CssPixels::from_integer(i64::from(MAXIMUM_RASTER_DIMENSION));
            let smallest_positive_value = CssPixels::from_raw(1);
            let css_size = |size: f32| CssPixels::nearest_value_for_f32(size).clamp(smallest_positive_value, maximum);
            let (css_width, css_height) = (css_size(dest_size.0), css_size(dest_size.1));
            let mut raster_scale = accumulated_scale.0.max(accumulated_scale.1);
            if raster_scale.is_nan() || raster_scale <= 0.0 {
                raster_scale = 1.0;
            }
            let maximum_raster_scale = MAXIMUM_RASTER_DIMENSION as f32 / css_width.max(css_height).to_float();
            raster_scale = raster_scale.min(maximum_raster_scale);
            let key = FfiVectorImageKey {
                css_width,
                css_height,
                raster_scale,
                color_scheme,
            };
            (key, raster_size_of(key))
        };
        let host = self.render_at_scale(key);
        (!host.is_null()).then_some(VectorImagePaint {
            host,
            css_width: key.css_width.raw_value(),
            css_height: key.css_height.raw_value(),
            raster_scale: key.raster_scale,
            color_scheme: key.color_scheme,
            list_width: list_size.0,
            list_height: list_size.1,
        })
    }
}

impl AnimatedBitmap {
    /// Has the animation start over if the image has clients and its document is active and visible, or stop.
    fn restart_animation(&self, clients: &ImageClients) {
        let is_animating = clients.has_clients()
            && self.document_observer.get().is_some_and(|observer| {
                // SAFETY: The observer is live.
                unsafe { web_html_decoded_image_data_document_is_fully_active_and_visible(observer.non_null()) }
            });
        self.image.set_is_animating(is_animating);
    }
}

impl DecodedImageData {
    fn update_has_clients(&self) {
        self.facts.has_clients.set(self.clients.has_clients());
    }

    fn on_client_registered(&self) {
        match &self.content {
            Content::Bitmap(_) => {}
            Content::AnimatedBitmap(animated) => {
                // NB: Animations should start when the first client is registered while the document is active and visible.
                if animated.should_start_animation_on_client_registration.replace(false) {
                    animated.restart_animation(&self.clients);
                }
            }
            Content::Vector(vector) => {
                // NB: Animations pause while the image has no clients, so continue them.
                // SAFETY: The root element is live.
                unsafe { web_svg_image_continue_animations(vector.root()) };
            }
        }
    }

    fn vector(&self) -> &Vector {
        match &self.content {
            Content::Vector(vector) => vector,
            _ => panic!("only an SVG image is rendered"),
        }
    }

    fn did_request_frame(this: DataRef, vm: &Vm) {
        let vector = this.vector();
        // Recording the SVG image can itself schedule a frame request through the inner document. Ignore those requests
        // so we do not invalidate caches while populating them.
        if vector.is_recording_display_list.get() {
            return;
        }

        vector.natural_size.set(None);
        vector.rendered_frames.borrow_mut().clear();
        // SAFETY: The root element is live.
        unsafe { svg_image_forget_renderings(on_main_thread(vm), vector.root().cast::<NodeCell>().as_ref()) };

        // NB: Frame requests arrive synchronously from the SVG document, possibly while a client document is in the
        //     middle of layout or paint; for example, a natural size query during intrinsic size measurement flushes
        //     style in the SVG document, and applying the resulting invalidation requests a frame. Clients respond to
        //     the notification by invalidating their own style and layout, which must never happen during their layout,
        //     so defer (and coalesce) notifications until the event loop spins again.
        if vector.has_pending_client_notification.replace(true) {
            return;
        }
        deferred_invoke(vm, this, |_, this| {
            this.vector().has_pending_client_notification.set(false);
            this.clients.notify();
        });
    }

    fn document_state_changed(&self, change: DocumentStateChange) {
        let Content::AnimatedBitmap(animated) = &self.content else {
            return;
        };
        // OPTIMIZATION: To avoid CPU churn in background tabs we cancel the animation when the document is inactive or
        //               hidden. Other browsers disagree on what should happen when the document becomes active again,
        //               one continues the animation from where it would be if it had been running the whole time, and
        //               another restarts the animation. For now we restart the animation since that's simpler.
        match change {
            DocumentStateChange::BecameInactive | DocumentStateChange::BecameHidden => {
                animated.image.set_is_animating(false);
            }
            DocumentStateChange::BecameActive | DocumentStateChange::BecameVisible => {
                if !self.clients.has_clients() {
                    animated.should_start_animation_on_client_registration.set(true);
                }
                animated.restart_animation(&self.clients);
            }
        }
    }
}

/// Image data that C++ lends for the length of a call, and the VM whose heap it lives in.
fn lent(cell: &EmbedderCell<DecodedImageData>) -> (&Vm, DataRef) {
    // SAFETY: The reference is to a live cell, which lives in the heap of its VM.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(core::ptr::from_ref(cell).cast()) };
    (vm, Gc::from_ref(cell))
}

pub(crate) fn data_from_ref(image_data: DecodedImageDataRef) -> DataRef {
    // SAFETY: The reference is to live image data.
    unsafe { Gc::from_non_null(image_data.cell().cast()) }
}

/// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
pub(crate) fn restart_the_animation(image_data: DecodedImageDataRef) {
    let data = data_from_ref(image_data);
    if let Content::AnimatedBitmap(animated) = &data.content {
        animated.restart_animation(&data.clients);
    }
}

/// The natural size of an SVG image.
pub(crate) fn vector_image_natural_size(image_data: DecodedImageDataRef) -> FfiNaturalSize {
    data_from_ref(image_data).vector().natural_size()
}

/// See ImageHooks::render_vector_image.
pub(crate) fn render_vector_image(image_data: DecodedImageDataRef, &key: &FfiVectorImageKey) -> *const c_void {
    data_from_ref(image_data).vector().render_at_scale(key)
}

fn ref_to(data: DataRef) -> DecodedImageDataRef {
    // SAFETY: The image data is live, on the main thread, which runs the bindings.
    unsafe { DecodedImageDataRef::from_cell(data.as_non_null().cast()) }
}

/// New image data in the heap of `document` for what the decoder made of the encoded data, or None if its frame cannot be mapped.
///
/// A still image without its frame is decoded by the compositor once a display list draws it, at the size its draws need, or
/// at the smallest size that still covers the ideal size, once script asks for that. It is decoded in this process once its
/// pixels are read.
pub(crate) fn create_from_decoded_image(
    vm: &Vm,
    document: &CppDocument,
    image: DecodedImage,
    encoded_data: AnonymousBuffer,
    ideal_size: Option<IntSize>,
) -> Option<DecodedImageDataRef> {
    let first_frame = match image.first_frame {
        Some(frame) => Some(ImageFrameHandle::receive(frame)?),
        None => None,
    };
    let is_animated = image.frame_durations.len() > 1;
    // NB: The document of an SVG image is rasterized right away, so its images are drawn with frames at full size, and an
    //     animated one with its first frame.
    let is_drawn_by_compositor = !document.is_decoded_svg();
    if is_drawn_by_compositor && (is_animated || first_frame.is_none()) {
        // NB: The compositor would ask for the channel once it draws an image that it has to decode, when this thread may be
        //     busy.
        // SAFETY: The document is live.
        unsafe { web_html_connect_compositor_to_image_decoder(document.as_ptr()) };
    }

    let clients = Rc::new(ImageClients::default());
    if is_drawn_by_compositor && is_animated {
        let image = AnimatedImage::new(first_frame?, &image.frame_durations, image.loop_count, encoded_data);
        return Some(create_animated_bitmap(vm, document, clients, Rc::new(image)));
    }

    let mut natural_size = image.natural_size;
    let mut can_decode_at_reduced_sizes = image.can_decode_at_reduced_sizes;
    let mut reduction_denominator = 1;
    if let Some(frame) = &first_frame {
        // NB: The decoder parses untrusted data, so its word that the frame is a reduction of a larger image is only taken for a
        //     size the frame could have been reduced to.
        let frame_size = IntSize {
            width: frame.width(),
            height: frame.height(),
        };
        let reduction = (is_drawn_by_compositor && can_decode_at_reduced_sizes)
            .then(|| natural_size.reduction_denominator_giving(frame_size))
            .flatten();
        can_decode_at_reduced_sizes = reduction.is_some();
        reduction_denominator = reduction.unwrap_or(1);
        if reduction.is_none() {
            natural_size = frame_size;
        }
    } else if can_decode_at_reduced_sizes {
        reduction_denominator = natural_size.reduction_denominator_covering(ideal_size);
    }

    let natural_size = (natural_size.width, natural_size.height);
    let image = bitmap_image::create(
        clients.clone(),
        first_frame,
        natural_size,
        can_decode_at_reduced_sizes,
        reduction_denominator,
        is_drawn_by_compositor,
        encoded_data,
    );
    let facts = facts(DecodedImageKind::Bitmap, natural_size, Rc::as_ptr(&image).cast());
    Some(ref_to(DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients,
        content: Content::Bitmap(image),
    })))
}

fn create_animated_bitmap(
    vm: &Vm,
    document: &CppDocument,
    clients: Rc<ImageClients>,
    image: Rc<AnimatedImage>,
) -> DecodedImageDataRef {
    let facts = facts(
        DecodedImageKind::AnimatedBitmap,
        (image.first_frame().width(), image.first_frame().height()),
        Rc::as_ptr(&image).cast(),
    );
    let data = DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients,
        content: Content::AnimatedBitmap(Box::new(AnimatedBitmap {
            image,
            document_observer: OnceCell::new(),
            should_start_animation_on_client_registration: Cell::new(true),
        })),
    });
    let image_data = ref_to(data);
    // SAFETY: The document and the cell are live, and LibWeb returns a live DocumentObserver.
    let observer = unsafe {
        let document = document.as_cell().non_null();
        CppCell::from_raw(web_html_decoded_image_data_observe_document(document, image_data.cell()).as_ptr())
    };
    if let Content::AnimatedBitmap(animated) = &data.content {
        let _ = animated.document_observer.set(observer);
    }
    image_data
}

/// New image data of the SVG image whose document has `root`, an SVG::SVGSVGElement, at its root.
///
/// # Safety
///
/// `root` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_decoded_image_data_create_vector(root: NonNull<c_void>) -> DecodedImageDataRef {
    // SAFETY: Guaranteed by the caller.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(root.as_ptr()) };
    let facts = facts(DecodedImageKind::Vector, (0, 0), root.as_ptr());
    ref_to(DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients: Rc::new(ImageClients::default()),
        content: Content::Vector(Box::new(Vector {
            // SAFETY: Guaranteed by the caller.
            root: unsafe { CppCell::from_raw(root.as_ptr()) },
            natural_size: Cell::new(None),
            rendered_frames: RefCell::new(Vec::new()),
            color_scheme: Cell::new(0),
            is_recording_display_list: Cell::new(false),
            has_pending_client_notification: Cell::new(false),
        })),
    }))
}

/// See ImageHooks::register_client.
///
/// # Safety
///
/// `client` must unregister with unregister_element() before it dies.
pub(crate) unsafe fn register_element(client: &NodeCell, registered: &Cell<usize>, image_data: DecodedImageDataRef) {
    // SAFETY: The cell is live, and the call is made on the main thread, which owns its heap.
    let weak = unsafe { WeakImpl::for_cell(image_data.cell()) };
    let previous = registered.replace(weak.into_raw().as_ptr() as usize);
    if let Some(previous) = NonNull::new(previous as *mut GCWeakImpl) {
        // SAFETY: The slot owned the reference to the GC::WeakImpl it held.
        drop(unsafe { WeakImpl::from_raw(previous) });
    }
    register_client(&data_from_ref(image_data), NonNull::from(client).cast());
}

/// See ImageHooks::unregister_client.
///
/// # Safety
///
/// `client` must be the element that registered as `registered` remembers.
pub(crate) unsafe fn unregister_element(client: &NodeCell, registered: &Cell<usize>) {
    let Some(raw) = NonNull::new(registered.replace(0) as *mut GCWeakImpl) else {
        return;
    };
    // SAFETY: The slot owned the reference to the GC::WeakImpl it held.
    let weak = unsafe { WeakImpl::from_raw(raw) };
    if let Some(cell) = weak.cell() {
        // SAFETY: The weak reference names a live cell of decoded image data.
        let image_data = unsafe { cell.cast::<EmbedderCell<DecodedImageData>>().as_ref() };
        unregister_client(image_data, NonNull::from(client).cast());
    }
}

/// Registers `client`, an element or a tagged CSS image resource, as a client of the image data `cell`.
pub(crate) fn register_client(cell: &EmbedderCell<DecodedImageData>, client: NonNull<c_void>) {
    let (_, data) = lent(cell);
    data.clients.register(client);
    data.update_has_clients();
    data.on_client_registered();
}

pub(crate) fn unregister_client(cell: &EmbedderCell<DecodedImageData>, client: NonNull<c_void>) {
    let (_, data) = lent(cell);
    data.clients.unregister(client);
    data.update_has_clients();
}

/// Tells an animated image how its document changed.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_document_state_changed(
    cell: &EmbedderCell<DecodedImageData>,
    change: DocumentStateChange,
) {
    let (_, data) = lent(cell);
    data.document_state_changed(change);
}

/// The first Gfx::DecodedImageFrame of an animated raster image, which the image keeps alive, or null for another image.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_animated_first_frame(
    cell: &EmbedderCell<DecodedImageData>,
    premultiply_alpha: bool,
) -> *const c_void {
    let (_, data) = lent(cell);
    match &data.content {
        Content::AnimatedBitmap(animated) if !premultiply_alpha => animated.image.unpremultiplied_first_frame(),
        Content::AnimatedBitmap(animated) => animated.image.first_frame().as_raw(),
        _ => core::ptr::null(),
    }
}

/// What tests read of the image, if it is an animated raster image.
pub(crate) fn animated_facts_for_testing(data: &DecodedImageData) -> Option<AnimatedImageFactsForTesting> {
    let Content::AnimatedBitmap(animated) = &data.content else {
        return None;
    };
    let (frame_count, loop_count) = animated.image.frame_count_and_loop_count();
    Some(AnimatedImageFactsForTesting {
        image: animated.image.image_as_raw(),
        frame_count,
        loop_count,
        client_count: data.clients.len(),
    })
}

/// The Gfx::DecodedImageFrame of an SVG image rendered at the size in the color scheme, which the image keeps alive
/// until it is next asked for a frame, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_vector_frame(
    cell: &EmbedderCell<DecodedImageData>,
    width: i32,
    height: i32,
    color_scheme: u8,
) -> *const c_void {
    let (_, data) = lent(cell);
    data.vector()
        .current_frame((width, height), color_scheme)
        .map_or(core::ptr::null(), |frame| frame.as_raw())
}

/// The SVG image rendered at the size in the color scheme.
pub(crate) fn vector_frame(image_data: DataRef, size: (i32, i32), color_scheme: u8) -> Option<ImageFrameHandle> {
    image_data.vector().current_frame(size, color_scheme)
}

/// Decodes the SVG image at `url` whose file has the bytes, and calls back with it once its document has loaded
/// completely, or with none if it cannot be decoded.
///
/// NB: The document may never load completely, and keeps `on_decoded` until then. So that must hold cells weakly.
pub(crate) fn decode_svg_image<OnDecoded: FnOnce(Option<DecodedImageDataRef>) + 'static>(
    document: &CppDocument,
    url: &Url,
    bytes: &[u8],
    on_decoded: OnDecoded,
) {
    unsafe extern "C" fn call<OnDecoded: FnOnce(Option<DecodedImageDataRef>)>(
        context: NonNull<c_void>,
        image_data: Option<DecodedImageDataRef>,
    ) {
        // SAFETY: The context is the one below, and C++ calls back on this thread, one call at a time.
        if let Some(on_decoded) = unsafe { context.cast::<Option<OnDecoded>>().as_mut() }.take() {
            on_decoded(image_data);
        }
    }
    unsafe extern "C" fn destroy<OnDecoded>(context: NonNull<c_void>) {
        // SAFETY: The context is the one below, which C++ destroys once.
        drop(unsafe { Box::from_raw(context.cast::<Option<OnDecoded>>().as_ptr()) });
    }
    let context = NonNull::from(Box::leak(Box::new(Some(on_decoded)))).cast();
    // SAFETY: The document is live, the URL and the bytes are lent for the call, and the functions take the context.
    unsafe {
        web_svg_decode_image(
            document.as_ptr(),
            &RustUrl::from_url(url),
            ak::Span::new(bytes),
            context,
            call::<OnDecoded>,
            destroy::<OnDecoded>,
        );
    }
}

/// Writes how to paint an SVG image into a destination rectangle of the size, which the visual context chain shows at the
/// accumulated scale, to `paint`, and answers whether there is anything to paint.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn web_rust_decoded_image_data_vector_image_paint(
    cell: &EmbedderCell<DecodedImageData>,
    dest_width: f32,
    dest_height: f32,
    accumulated_scale_x: f32,
    accumulated_scale_y: f32,
    color_scheme: u8,
    paint: &mut VectorImagePaint,
) -> bool {
    let (_, data) = lent(cell);
    let Some(image_paint) = data.vector().image_paint(
        (dest_width, dest_height),
        (accumulated_scale_x, accumulated_scale_y),
        color_scheme,
    ) else {
        return false;
    };
    *paint = image_paint;
    true
}

/// Has the document of an SVG image keep a rendering of it for the key, and answers the document's host, which keeps it,
/// or null where the image has nothing to show.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_render_at_scale(
    cell: &EmbedderCell<DecodedImageData>,
    css_width: i32,
    css_height: i32,
    raster_scale: f32,
    color_scheme: u8,
) -> *const c_void {
    let (_, data) = lent(cell);
    data.vector().render_at_scale(FfiVectorImageKey {
        css_width: CssPixels::from_raw(css_width),
        css_height: CssPixels::from_raw(css_height),
        raster_scale,
        color_scheme,
    })
}

/// Tells an SVG image that its document asked for a frame, so that what it rendered is out of date.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_did_request_frame(cell: &EmbedderCell<DecodedImageData>) {
    let (vm, data) = lent(cell);
    DecodedImageData::did_request_frame(data, vm);
}
