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
//! - An animated raster image, which the compositor moves through by itself under the id of its first frame. The
//!   display lists draw that frame, so they stay the same as the image advances, and the main thread only starts and
//!   stops the animation.
//! - An SVG image, whose document C++ lays out and records at the sizes the image is drawn at. What it rendered is kept
//!   here, by size, until the document asks for a new frame.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use libcompositing_rust::css_pixels::CssPixels;
use libgc_api::WeakImpl;
use libgc_api::capi::GCWeakImpl;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, ExternalMemorySize, Gc, Trace, Visitor, Vm};
use libweb_rust::dom::bindings::{OnMainThreadByContract, svg_element_has_active_view_box, svg_element_view_box_size};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::bitmap_image::{self, BitmapImage};
use libweb_rust::html::decoded_image::{
    AnimatedImageFactsForTesting, DECODED_IMAGE_DATA_FACTS_OFFSET, DecodedImageDataFacts, DecodedImageKind,
    DocumentStateChange, ImageClients, VectorImagePaint, VectorNaturalSize, VectorSizing,
};

use crate::bindings::cpp_cell::CppCell;
use crate::bindings::promise::deferred_invoke;

unsafe extern "C" {
    /// A new DOM::DocumentObserver of the document, which tells the cell when the document becomes active or inactive,
    /// or visible or hidden, through web_rust_decoded_image_data_document_state_changed().
    fn web_html_decoded_image_data_observe_document(
        document: NonNull<c_void>,
        cell: NonNull<c_void>,
    ) -> NonNull<c_void>;
    /// Whether the document of the DOM::DocumentObserver is fully active and visible.
    fn web_html_decoded_image_data_document_is_fully_active_and_visible(observer: NonNull<c_void>) -> bool;
    /// Starts the animation of the frame with the id on the compositor host the WeakPtr<CompositorHost> names, if that is
    /// still alive.
    fn web_html_animated_image_start(compositor_host: NonNull<c_void>, frame_id: u64);
    /// Stops the animation of the frame with the id.
    fn web_html_animated_image_stop(compositor_host: NonNull<c_void>, frame_id: u64);
    /// Removes the animation of the frame with the id from the compositor host the WeakPtr<CompositorHost> names, which
    /// may be null, destroys the WeakPtr, and stops the decode of the animation unless the decoder that gave it has been
    /// replaced since.
    fn web_html_animated_image_destroy(
        compositor_host: *mut c_void,
        frame_id: u64,
        session_id: i64,
        image_decoder_client_generation: u64,
    );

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
    /// Classifies the image for force dark from a sample of its rendering for the key, unless `verdict` is one already,
    /// tells the host of its document, and answers the verdict, or -1 where there is none.
    fn web_svg_image_classify_for_force_dark(
        root: NonNull<c_void>,
        css_width: i32,
        css_height: i32,
        raster_scale: f32,
        color_scheme: u8,
        verdict: i8,
    ) -> i8;
    /// Has the host of the document of the SVG image forget the renderings it keeps.
    fn web_svg_image_forget_renderings(root: NonNull<c_void>);
    /// Continues the animations of the document of the SVG image, which pause while it has no clients.
    fn web_svg_image_continue_animations(root: NonNull<c_void>);
    /// Tears down the layout tree of the document of an SVG image that dies.
    fn web_svg_image_tear_down(root: NonNull<c_void>);
}

/// What the cell holds for an animated raster image.
struct AnimatedBitmap {
    session_id: i64,
    frame_count: u32,
    loop_count: u32,
    /// The frame that the display lists draw, whose pixels the compositor replaces as the image advances.
    first_frame: ImageFrameHandle,
    /// The first frame under an id of its own, for what wants the default image rather than the animation, such as
    /// feImage.
    default_frame: ImageFrameHandle,
    image_decoder_client_generation: u64,
    /// A WeakPtr<CompositorHost> that C++ allocated, which the image destroys, or none on a page with no compositor host,
    /// such as that of an SVG image, which shows the first frame.
    compositor_host: Option<NonNull<c_void>>,
    document_observer: OnceCell<CppCell>,
    should_start_animation_on_client_registration: Cell<bool>,
}

/// A force dark verdict of an SVG image for a rendering of it.
#[derive(Clone, Copy)]
struct ForceDarkVerdict {
    key: VectorImageKey,
    should_invert: bool,
}

/// What an SVG image is rendered for.
#[derive(Clone, Copy, PartialEq)]
struct VectorImageKey {
    css_width: CssPixels,
    css_height: CssPixels,
    raster_scale: f32,
    color_scheme: u8,
}

/// What the cell holds for an SVG image.
struct Vector {
    /// The SVG::SVGSVGElement at the root of the image's document, which the facts name.
    root: CppCell,
    natural_size: Cell<Option<VectorNaturalSize>>,
    rendered_frames: RefCell<Vec<((i32, i32), ImageFrameHandle)>>,
    force_dark_verdicts: RefCell<Vec<ForceDarkVerdict>>,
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
            Content::AnimatedBitmap(animated) => animated.first_frame.size_in_bytes(),
            Content::Vector(vector) => {
                let frames = vector.rendered_frames.borrow();
                frames.iter().fold(
                    frames.capacity() * core::mem::size_of::<((i32, i32), ImageFrameHandle)>(),
                    |size, (_, frame)| size.saturating_add(frame.size_in_bytes()),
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
        Content::AnimatedBitmap(animated) => {
            // SAFETY: The image owns the WeakPtr, which nothing uses after this.
            unsafe {
                web_html_animated_image_destroy(
                    animated.compositor_host.map_or(core::ptr::null_mut(), NonNull::as_ptr),
                    animated.first_frame.id(),
                    animated.session_id,
                    animated.image_decoder_client_generation,
                );
            }
        }
        // SAFETY: The root element is intact while the cell is.
        Content::Vector(vector) => unsafe { web_svg_image_tear_down(vector.root.non_null()) },
    }
}

static DECODED_IMAGE_DATA_CLASS: EmbedderClass<DecodedImageData> =
    EmbedderClass::new_with_external_memory_size("DecodedImageData").with_finalize(finalize);

impl EmbedderValue for DecodedImageData {
    const CLASS: &'static EmbedderClass<Self> = &DECODED_IMAGE_DATA_CLASS;
}

type DataRef = Gc<EmbedderCell<DecodedImageData>>;

thread_local! {
    static NEXT_VECTOR_CONTENT_IDENTITY: Cell<u64> = const { Cell::new(1) };
}

fn next_vector_content_identity() -> u64 {
    NEXT_VECTOR_CONTENT_IDENTITY.with(|identity| {
        let next = identity.get();
        identity.set(next + 1);
        next
    })
}

fn facts(kind: DecodedImageKind, natural_size: (i32, i32), content: *const c_void) -> DecodedImageDataFacts {
    DecodedImageDataFacts {
        kind,
        is_cors_cross_origin: Cell::new(false),
        has_clients: Cell::new(false),
        natural_width: natural_size.0,
        natural_height: natural_size.1,
        content,
        vector_content_identity: Cell::new(0),
    }
}

impl VectorImageKey {
    fn of(css_width: i32, css_height: i32, raster_scale: f32, color_scheme: u8) -> Self {
        Self {
            css_width: CssPixels::from_raw(css_width),
            css_height: CssPixels::from_raw(css_height),
            raster_scale,
            color_scheme,
        }
    }
}

/// C++'s lroundf(), which rounds half away from zero, as an int.
fn rounded(value: f32) -> i32 {
    value.round() as i32
}

/// The size of the raster of an SVG image's rendering for the key, as its CSS size at its raster scale.
fn raster_size_of(key: VectorImageKey) -> (i32, i32) {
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
    fn natural_size(&self) -> VectorNaturalSize {
        if let Some(natural_size) = self.natural_size.get() {
            return natural_size;
        }
        let mut sizing = VectorSizing::default();
        // SAFETY: The root element is live.
        unsafe { web_svg_image_sizing(self.root(), &mut sizing) };
        let mut natural_size = VectorNaturalSize {
            has_width: sizing.has_width,
            width: sizing.width,
            has_height: sizing.has_height,
            height: sizing.height,
            ..VectorNaturalSize::default()
        };
        if sizing.has_width && sizing.has_height && sizing.width > 0 && sizing.height > 0 {
            natural_size.has_aspect_ratio = true;
            natural_size.aspect_ratio_numerator = sizing.width;
            natural_size.aspect_ratio_denominator = sizing.height;
        } else if let Some((view_box_width, view_box_height)) =
            // SAFETY: The root element is live, and the image is sized on the main thread.
            unsafe {
                svg_element_view_box_size(OnMainThreadByContract::new(), self.root().cast::<NodeCell>().as_ref())
            }
        {
            let view_box_width = CssPixels::nearest_value_for(view_box_width);
            let view_box_height = CssPixels::nearest_value_for(view_box_height);
            if view_box_width.raw_value() != 0 && view_box_height.raw_value() != 0 {
                natural_size.has_aspect_ratio = true;
                natural_size.aspect_ratio_numerator = view_box_width.raw_value();
                natural_size.aspect_ratio_denominator = view_box_height.raw_value();
            }
        }
        // NB: The style flush of the sizing may clear this cache through a frame request, so the result is stored only
        //     after it.
        self.natural_size.set(Some(natural_size));
        natural_size
    }

    /// Has the image's document keep a rendering of the image for `key`, laid out at the key's CSS size and recorded at
    /// its CSS size times its raster scale, and answers the document's host, which keeps it, or null where the image has
    /// nothing to show.
    fn render_at_scale(&self, key: VectorImageKey) -> *const c_void {
        let VectorImageKey {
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
            self.rendered_frames.borrow_mut().clear();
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

    // Force dark classifies an SVG image as a whole, from a sample of its authored pixels, as it does a raster image: An
    // image that comes out as an icon or line art is inverted as one picture, which keeps the contrast between its parts.
    fn classify_for_force_dark(&self, key: VectorImageKey) {
        let known = self
            .force_dark_verdicts
            .borrow()
            .iter()
            .find(|verdict| verdict.key == key)
            .map(|verdict| verdict.should_invert);
        // SAFETY: The root element is live.
        let verdict = unsafe {
            web_svg_image_classify_for_force_dark(
                self.root(),
                key.css_width.raw_value(),
                key.css_height.raw_value(),
                key.raster_scale,
                key.color_scheme,
                known.map_or(-1, i8::from),
            )
        };
        if known.is_some() || verdict < 0 {
            return;
        }
        // An image resized through many sizes would otherwise keep a verdict for each; a dropped one is worked out again.
        const MAXIMUM_FORCE_DARK_VERDICTS: usize = 8;
        let mut verdicts = self.force_dark_verdicts.borrow_mut();
        if verdicts.len() >= MAXIMUM_FORCE_DARK_VERDICTS {
            verdicts.remove(0);
        }
        verdicts.push(ForceDarkVerdict {
            key,
            should_invert: verdict != 0,
        });
    }

    fn current_frame(&self, size: (i32, i32)) -> *const c_void {
        if size.0 <= 0 || size.1 <= 0 {
            return core::ptr::null();
        }
        if let Some((_, frame)) = self
            .rendered_frames
            .borrow()
            .iter()
            .find(|(frame_size, _)| *frame_size == size)
        {
            return frame.as_raw();
        }

        let key = VectorImageKey {
            css_width: CssPixels::from_integer(i64::from(size.0)),
            css_height: CssPixels::from_integer(i64::from(size.1)),
            raster_scale: 1.0,
            color_scheme: self.color_scheme.get(),
        };
        let host = self.render_at_scale(key);
        if host.is_null() {
            return core::ptr::null();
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
            return core::ptr::null();
        }
        // SAFETY: C++ allocated the frame with new for this to take over.
        let frame = unsafe { ImageFrameHandle::adopt(frame) };
        let raw = frame.as_raw();
        // Prevent the cache from growing too big.
        // FIXME: Evict least used entries.
        let mut frames = self.rendered_frames.borrow_mut();
        if frames.len() > 10 {
            frames.remove(0);
        }
        frames.push((size, frame));
        raw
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
            let key = VectorImageKey {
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
            let key = VectorImageKey {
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
    fn start_animation(&self) {
        if let Some(compositor_host) = self.compositor_host {
            // SAFETY: The image owns the WeakPtr.
            unsafe { web_html_animated_image_start(compositor_host, self.first_frame.id()) };
        }
    }

    fn stop_animation(&self) {
        if let Some(compositor_host) = self.compositor_host {
            // SAFETY: The image owns the WeakPtr.
            unsafe { web_html_animated_image_stop(compositor_host, self.first_frame.id()) };
        }
    }

    fn start_animation_if_needed(&self, clients: &ImageClients) {
        // NB: Animations should start when the first client is registered while the document is active and visible.
        let Some(observer) = self.document_observer.get() else {
            return;
        };
        // SAFETY: The observer is live.
        if !clients.has_clients()
            || !unsafe { web_html_decoded_image_data_document_is_fully_active_and_visible(observer.non_null()) }
        {
            return;
        }
        self.start_animation();
    }

    fn restart_animation(&self, clients: &ImageClients) {
        self.stop_animation();
        self.start_animation_if_needed(clients);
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
                if !animated.should_start_animation_on_client_registration.replace(false) {
                    return;
                }
                animated.start_animation_if_needed(&self.clients);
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

        this.facts.vector_content_identity.set(next_vector_content_identity());
        vector.natural_size.set(None);
        vector.rendered_frames.borrow_mut().clear();
        vector.force_dark_verdicts.borrow_mut().clear();
        // SAFETY: The root element is live.
        unsafe { web_svg_image_forget_renderings(vector.root()) };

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
            DocumentStateChange::BecameInactive | DocumentStateChange::BecameHidden => animated.stop_animation(),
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

fn into_raw(data: DataRef) -> NonNull<c_void> {
    NonNull::new(data.as_ptr().cast()).expect("a cell is not null")
}

/// New image data of a raster image that shows `frame`, the first of the `frame_count` frames the decoder gave, or null
/// for one that is yet to be decoded, in the heap of `document`, see libweb_rust's bitmap_image::create().
///
/// # Safety
///
/// `document` must be a live document, the frame must be null or live, the encoded data must be a C++ ByteBuffer that nothing
/// reads after the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn web_rust_decoded_image_data_create_bitmap(
    document: NonNull<c_void>,
    frame: *const c_void,
    frame_count: usize,
    natural_width: i32,
    natural_height: i32,
    can_decode_at_reduced_sizes: bool,
    first_reduction_denominator: u8,
    draws_are_reported: bool,
    encoded_data: *mut c_void,
    encoded_data_size: usize,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(document.as_ptr()) };
    let clients = Rc::new(ImageClients::default());
    // SAFETY: Guaranteed by the caller.
    let (image, natural_size) = unsafe {
        bitmap_image::create(
            Rc::clone(&clients),
            frame,
            frame_count,
            natural_width,
            natural_height,
            can_decode_at_reduced_sizes,
            first_reduction_denominator,
            draws_are_reported,
            encoded_data,
            encoded_data_size,
        )
    };
    let facts = facts(DecodedImageKind::Bitmap, natural_size, Rc::as_ptr(&image).cast());
    into_raw(DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients,
        content: Content::Bitmap(image),
    }))
}

/// New image data of an animated raster image in the heap of `document`, which the compositor host that
/// `compositor_host`, a WeakPtr<CompositorHost> allocated with new for the image to take over, or null, names animates
/// under the id of `first_frame`. `default_frame` is that frame under an id of its own. Both frames are allocated with new
/// for the image to take over.
///
/// # Safety
///
/// `document` must be a live document, the frames must be ones C++ hands over, `compositor_host` one C++ hands over or
/// null, and the call must be made on the main thread.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn web_rust_decoded_image_data_create_animated_bitmap(
    document: NonNull<c_void>,
    session_id: i64,
    frame_count: u32,
    loop_count: u32,
    first_frame: NonNull<c_void>,
    default_frame: NonNull<c_void>,
    image_decoder_client_generation: u64,
    compositor_host: *mut c_void,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(document.as_ptr()) };
    // SAFETY: Guaranteed by the caller.
    let (first_frame, default_frame) = unsafe {
        (
            ImageFrameHandle::adopt(first_frame.as_ptr()),
            ImageFrameHandle::adopt(default_frame.as_ptr()),
        )
    };
    let facts = facts(
        DecodedImageKind::AnimatedBitmap,
        (first_frame.width(), first_frame.height()),
        first_frame.as_raw(),
    );
    let data = DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients: Rc::new(ImageClients::default()),
        content: Content::AnimatedBitmap(Box::new(AnimatedBitmap {
            session_id,
            frame_count,
            loop_count,
            first_frame,
            default_frame,
            image_decoder_client_generation,
            compositor_host: NonNull::new(compositor_host),
            document_observer: OnceCell::new(),
            should_start_animation_on_client_registration: Cell::new(true),
        })),
    });
    let cell = into_raw(data);
    // SAFETY: The document and the cell are live, and LibWeb returns a live DocumentObserver.
    let observer = unsafe { CppCell::from_raw(web_html_decoded_image_data_observe_document(document, cell).as_ptr()) };
    if let Content::AnimatedBitmap(animated) = &data.content {
        let _ = animated.document_observer.set(observer);
    }
    cell
}

/// New image data of the SVG image whose document has `root`, an SVG::SVGSVGElement, at its root.
///
/// # Safety
///
/// `root` must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_decoded_image_data_create_vector(root: NonNull<c_void>) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(root.as_ptr()) };
    let facts = facts(DecodedImageKind::Vector, (0, 0), root.as_ptr());
    facts.vector_content_identity.set(next_vector_content_identity());
    into_raw(DECODED_IMAGE_DATA_CLASS.allocate(vm, |_| DecodedImageData {
        facts,
        clients: Rc::new(ImageClients::default()),
        content: Content::Vector(Box::new(Vector {
            // SAFETY: Guaranteed by the caller.
            root: unsafe { CppCell::from_raw(root.as_ptr()) },
            natural_size: Cell::new(None),
            rendered_frames: RefCell::new(Vec::new()),
            force_dark_verdicts: RefCell::new(Vec::new()),
            color_scheme: Cell::new(0),
            is_recording_display_list: Cell::new(false),
            has_pending_client_notification: Cell::new(false),
        })),
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_set_is_cors_cross_origin(
    cell: &EmbedderCell<DecodedImageData>,
    value: bool,
) {
    let (_, data) = lent(cell);
    data.facts.is_cors_cross_origin.set(value);
}

/// Registers the element `client` as a client of `image_data` where there is image data, and remembers in `registered`,
/// which holds the raw GC::WeakImpl of the image data the element registered with or 0, what it registered with.
///
/// # Safety
///
/// `client` must be a live element, which unregisters with web_rust_image_client_unregister() before it dies.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_image_client_register(
    client: NonNull<c_void>,
    registered: &Cell<usize>,
    image_data: Option<&EmbedderCell<DecodedImageData>>,
) {
    let Some(cell) = image_data else {
        return;
    };
    // SAFETY: The cell is live, and the call is made on the main thread, which owns its heap.
    let weak = unsafe { WeakImpl::for_cell(NonNull::from(cell).cast()) };
    let previous = registered.replace(weak.into_raw().as_ptr() as usize);
    if let Some(previous) = NonNull::new(previous as *mut GCWeakImpl) {
        // SAFETY: The slot owned the reference to the GC::WeakImpl it held.
        drop(unsafe { WeakImpl::from_raw(previous) });
    }
    register_client(cell, client);
}

/// Unregisters the element `client` from the image data it registered with as `registered` remembers, if that is still
/// alive, and forgets it. An element unregisters from its finalizer, when its image data may have been collected.
///
/// # Safety
///
/// `client` must be the element that registered as `registered` remembers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_image_client_unregister(client: NonNull<c_void>, registered: &Cell<usize>) {
    let Some(raw) = NonNull::new(registered.replace(0) as *mut GCWeakImpl) else {
        return;
    };
    // SAFETY: The slot owned the reference to the GC::WeakImpl it held.
    let weak = unsafe { WeakImpl::from_raw(raw) };
    if let Some(cell) = weak.cell() {
        // SAFETY: The weak reference names a live cell of decoded image data.
        unregister_client(
            unsafe { cell.cast::<EmbedderCell<DecodedImageData>>().as_ref() },
            client,
        );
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

/// https://html.spec.whatwg.org/multipage/rendering.html#restart-the-animation
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_restart_animation(cell: &EmbedderCell<DecodedImageData>) {
    let (_, data) = lent(cell);
    if let Content::AnimatedBitmap(animated) = &data.content {
        animated.restart_animation(&data.clients);
    }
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

/// The Gfx::DecodedImageFrame of the image's default image, which the image keeps alive, or null for an image that has
/// to be rendered, see DecodedImageData::default_frame().
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_animated_default_frame(
    cell: &EmbedderCell<DecodedImageData>,
) -> *const c_void {
    let (_, data) = lent(cell);
    match &data.content {
        // FIXME: This should account for if the file specifies a default frame other than the first frame e.g. the
        //        "static image" in APNG or the "primary image item" in AVIF.
        Content::AnimatedBitmap(animated) => animated.default_frame.as_raw(),
        _ => core::ptr::null(),
    }
}

/// Writes what tests read of the image to `facts`, and answers whether it is an animated raster image.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_animated_facts_for_testing(
    cell: &EmbedderCell<DecodedImageData>,
    facts: &mut AnimatedImageFactsForTesting,
) -> bool {
    let (_, data) = lent(cell);
    let Content::AnimatedBitmap(animated) = &data.content else {
        return false;
    };
    *facts = AnimatedImageFactsForTesting {
        compositor_host: animated.compositor_host.map_or(core::ptr::null_mut(), NonNull::as_ptr),
        frame_id: animated.first_frame.id(),
        session_id: animated.session_id,
        frame_count: animated.frame_count,
        loop_count: animated.loop_count,
        client_count: data.clients.len(),
    };
    true
}

/// Writes the natural size of an SVG image to `natural_size`.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_vector_natural_size(
    cell: &EmbedderCell<DecodedImageData>,
    natural_size: &mut VectorNaturalSize,
) {
    let (_, data) = lent(cell);
    *natural_size = data.vector().natural_size();
}

/// The Gfx::DecodedImageFrame of an SVG image rendered at the size, which the image keeps alive until it is next asked
/// for a frame, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_vector_frame(
    cell: &EmbedderCell<DecodedImageData>,
    width: i32,
    height: i32,
) -> *const c_void {
    let (_, data) = lent(cell);
    data.vector().current_frame((width, height))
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
/// or null where the image has nothing to show. Where `classifies_for_force_dark` is set, also has the host know how
/// force dark treats the rendering.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_render_at_scale(
    cell: &EmbedderCell<DecodedImageData>,
    css_width: i32,
    css_height: i32,
    raster_scale: f32,
    color_scheme: u8,
    classifies_for_force_dark: bool,
) -> *const c_void {
    let (_, data) = lent(cell);
    let vector = data.vector();
    let key = VectorImageKey::of(css_width, css_height, raster_scale, color_scheme);
    let host = vector.render_at_scale(key);
    if !host.is_null() && classifies_for_force_dark {
        vector.classify_for_force_dark(key);
    }
    host
}

/// Tells an SVG image that its document asked for a frame, so that what it rendered is out of date.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_decoded_image_data_did_request_frame(cell: &EmbedderCell<DecodedImageData>) {
    let (vm, data) = lent(cell);
    DecodedImageData::did_request_frame(data, vm);
}
