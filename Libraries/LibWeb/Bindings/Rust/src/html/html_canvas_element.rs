/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCanvasElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use ak::base64;
use libcompositing_rust::display_list::canvas_2d_recorder::{AlphaType, ColorSpace};
use libcompositing_rust::display_list::commands::CanvasId;
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    AllocatePlaceholderCanvas, GetPlaceholderCanvasPixels, ReleasePlaceholderCanvas,
};
use libgc_api::WeakImpl;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntRect, IntSize};
use libjs_rust::api::{ThrowCompletionOr, Trace, Value, Vm};
use libweb_rust::compositor::connection::CompositorConnection;
use libweb_rust::dom::bindings::{
    self as dom_bindings, CanvasContextMode, CanvasPresentation, OnMainThread, ReflectedAttribute, ShownCanvas,
};
use libweb_rust::dom::cssom_view::has_layout_box;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::CallbackFunction;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FromJs;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, allocate, cell_from_abi, cell_into_abi, realm_of_node_document};
use crate::bindings::promise::{deferred_invoke, pending_steps, run_pending_steps};
use crate::bindings::world::{self, BrandedCallContext, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::Canvas;
use crate::canvas_2d::exports::create_on_screen_context;
use crate::compositor_connection::SharedBuffer;
use crate::file_api::blob::Blob;
use crate::html::canvas_bitmap::{CanvasBitmap, ReadIn, bitmap_size_for_dimensions, read_in_for_serialization};
use crate::html::canvas_rendering_context2d::CanvasRenderingContext2D;
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use crate::html::image_bitmap_rendering_context_settings::ImageBitmapRenderingContextSettings;
use crate::html::offscreen_canvas::{OffscreenCanvas, PlaceholderToken, serialize_bitmap};
use crate::html::predefined_color_space::PredefinedColorSpace;
use crate::media_capture::media_stream::MediaStream;
use crate::web_gl::exports::create_context;
use crate::web_gl::state::{ContextRef, ContextState as WebGLContext, WebGLVersion};
use crate::web_gl::web_gl_rendering_context::WebGLRenderingContext;
use crate::web_gl::web_gl_rendering_context_base::WebGLContextAttributes;
use crate::web_gl::web_gl2_rendering_context::WebGL2RenderingContext;

unsafe extern "C" {
    /// The Web::Compositor::CompositorConnection of the page of the canvas element, or null if it has none.
    #[expect(improper_ctypes, reason = "C++ holds the connection opaque, by pointer")]
    fn web_html_canvas_element_compositor_connection(canvas: *mut c_void) -> *const CompositorConnection;

    /// Queues an element task on the canvas blob serialization task source given the canvas element, which runs the
    /// steps with the cell.
    fn web_html_canvas_element_queue_blob_serialization_task(
        canvas: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// The MediaStream of a new capture of the canvas element at the frame request rate, if it has one, or null if
    /// the bitmap of the canvas element is not origin-clean.
    fn web_html_canvas_element_capture_stream(
        canvas: *mut c_void,
        has_frame_request_rate: bool,
        frame_request_rate: f64,
    ) -> *mut c_void;
}

thread_local! {
    static PLACEHOLDER_CANVAS_ELEMENTS: RefCell<HashMap<PlaceholderToken, WeakImpl>> = RefCell::default();
}

/// https://html.spec.whatwg.org/multipage/canvas.html#renderingcontext
#[derive(Clone, Copy)]
#[expect(clippy::enum_variant_names, reason = "the variants have the interfaces' names")]
pub(crate) enum RenderingContext {
    CanvasRenderingContext2D(Ref<CanvasRenderingContext2D>),
    ImageBitmapRenderingContext(Ref<ImageBitmapRenderingContext>),
    WebGLRenderingContext(Ref<WebGLRenderingContext>),
    WebGL2RenderingContext(Ref<WebGL2RenderingContext>),
}

/// The dictionary type that the options of getContext() are converted to, which its context id selects.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RenderingContextSettingsType {
    CanvasRenderingContext2DSettings,
    ImageBitmapRenderingContextSettings,
    WebGLContextAttributes,
    None,
}

/// The result of converting rendering context options.
pub(crate) enum RenderingContextSettings {
    CanvasRenderingContext2DSettings(CanvasRenderingContext2DSettings),
    ImageBitmapRenderingContextSettings(ImageBitmapRenderingContextSettings),
    WebGLContextAttributes(WebGLContextAttributes),
    Null,
}

impl RenderingContextSettings {
    /// The settings, which are a CanvasRenderingContext2DSettings.
    pub(crate) fn canvas_2d_settings(&self) -> CanvasRenderingContext2DSettings {
        match self {
            Self::CanvasRenderingContext2DSettings(settings) => *settings,
            _ => {
                unreachable!("the context id of a 2D context converts its options to CanvasRenderingContext2DSettings")
            }
        }
    }

    /// The settings, which are a WebGLContextAttributes.
    pub(crate) fn webgl_attributes(&self) -> WebGLContextAttributes {
        match self {
            Self::WebGLContextAttributes(attributes) => *attributes,
            _ => unreachable!("the context id of a WebGL context converts its options to WebGLContextAttributes"),
        }
    }

    /// The settings, which are an ImageBitmapRenderingContextSettings.
    pub(crate) fn bitmap_renderer_settings(&self) -> ImageBitmapRenderingContextSettings {
        match self {
            Self::ImageBitmapRenderingContextSettings(settings) => *settings,
            _ => unreachable!("the context id of a bitmap renderer converts its options to its settings"),
        }
    }
}

/// https://html.spec.whatwg.org/multipage/canvas.html#convert-rendering-context-options
pub(crate) fn convert_rendering_context_options(
    vm: &Vm,
    settings_type: RenderingContextSettingsType,
    options: Value,
) -> ThrowCompletionOr<RenderingContextSettings> {
    // 1. If options is not an object, then set options to null.
    let options = if options.is_object() { options } else { Value::NULL };

    // 2. Set options to the result of converting options to a JavaScript value.
    // NB: options is already a JavaScript value.

    #[cfg(not(web_idl_bindings))]
    {
        let _ = (vm, settings_type, options);
        unreachable!("converting rendering context options requires the generated bindings")
    }
    #[cfg(web_idl_bindings)]
    Ok(match settings_type {
        // 3. If contextId is "2d", then return the result of converting options to the dictionary type
        //    CanvasRenderingContext2DSettings.
        RenderingContextSettingsType::CanvasRenderingContext2DSettings => {
            RenderingContextSettings::CanvasRenderingContext2DSettings(CanvasRenderingContext2DSettings::from_js(
                vm, options,
            )?)
        }
        // 4. If contextId is "bitmaprenderer", then return the result of converting options to the dictionary type
        //    ImageBitmapRenderingContextSettings.
        RenderingContextSettingsType::ImageBitmapRenderingContextSettings => {
            RenderingContextSettings::ImageBitmapRenderingContextSettings(ImageBitmapRenderingContextSettings::from_js(
                vm, options,
            )?)
        }
        // 5. If contextId is "webgl" or "webgl2", then return the result of converting options to the dictionary type
        //    WebGLContextAttributes.
        RenderingContextSettingsType::WebGLContextAttributes => {
            RenderingContextSettings::WebGLContextAttributes(WebGLContextAttributes::from_js(vm, options)?)
        }
        // 6. Return null.
        RenderingContextSettingsType::None => RenderingContextSettings::Null,
    })
}

fn main_thread() -> impl OnMainThread {
    on_main_thread(Vm::of_this_thread())
}

/// The canvas context mode of the canvas element, and its context, if it has one.
fn context_of(this: &DomNode) -> (CanvasContextMode, Option<RenderingContext>) {
    let (mode, context) = dom_bindings::canvas_context(main_thread(), this.cell());
    // SAFETY: The canvas element holds a live context of its canvas context mode.
    let context = context.map(NonNull::as_ptr).map(|context| unsafe {
        match mode {
            CanvasContextMode::TwoD => RenderingContext::CanvasRenderingContext2D(cell_from_abi(context)),
            CanvasContextMode::BitmapRenderer => RenderingContext::ImageBitmapRenderingContext(cell_from_abi(context)),
            CanvasContextMode::WebGL => RenderingContext::WebGLRenderingContext(cell_from_abi(context)),
            CanvasContextMode::WebGL2 => RenderingContext::WebGL2RenderingContext(cell_from_abi(context)),
            CanvasContextMode::None | CanvasContextMode::Placeholder => unreachable!("the mode is that of a context"),
        }
    });
    (mode, context)
}

impl RenderingContext {
    fn webgl_state(&self) -> Option<&WebGLContext> {
        match self {
            Self::WebGLRenderingContext(context) => Some(context),
            Self::WebGL2RenderingContext(context) => Some(context),
            _ => None,
        }
    }
}

fn context_2d(this: &DomNode) -> Option<Ref<CanvasRenderingContext2D>> {
    match context_of(this).1 {
        Some(RenderingContext::CanvasRenderingContext2D(context)) => Some(context),
        _ => None,
    }
}

/// The canvas element of the wrapper.
pub(crate) fn canvas_element(canvas: CppInterface) -> DomNode {
    // SAFETY: The wrapper is a live HTMLCanvasElement, whose cell starts at its node.
    unsafe { DomNode::from_ptr(canvas.cell_ptr().as_ptr()) }.expect("a canvas is a node")
}

/// The size of the bitmap of the canvas element, which has the dimensions if it does not have the size of the valid
/// output bitmap of an ImageBitmapRenderingContext.
fn bitmap_size_or(this: &DomNode, size_for_dimensions: impl FnOnce(u32, u32) -> IntSize) -> IntSize {
    if let Some(RenderingContext::ImageBitmapRenderingContext(context)) = context_of(this).1
        && let Some(frame) = context.valid_output_bitmap()
    {
        return frame.map_or(IntSize::default(), |frame| IntSize {
            width: frame.width(),
            height: frame.height(),
        });
    }
    size_for_dimensions(
        dom_bindings::canvas_width(main_thread(), this.cell()),
        dom_bindings::canvas_height(main_thread(), this.cell()),
    )
}

/// The size of the bitmap of the canvas element, however large its dimensions are.
pub(crate) fn unlimited_bitmap_size(this: &DomNode) -> IntSize {
    // NB: The dimensions are at most 2147483647.
    bitmap_size_or(this, |width, height| IntSize {
        width: width.cast_signed(),
        height: height.cast_signed(),
    })
}

/// The size of the bitmap of the canvas element, which is empty if its dimensions are too large for a canvas.
pub(crate) fn bitmap_size(this: &DomNode) -> IntSize {
    bitmap_size_or(this, |width, height| {
        bitmap_size_for_dimensions(u64::from(width), u64::from(height))
    })
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
pub(crate) fn is_origin_clean(this: &DomNode) -> bool {
    let (mode, context) = context_of(this);
    match context {
        Some(RenderingContext::CanvasRenderingContext2D(context)) => context.origin_clean(),
        Some(RenderingContext::ImageBitmapRenderingContext(context)) => context.origin_clean(),
        // NB: The texture uploads of a WebGL context throw a "SecurityError" DOMException for a source that is not
        //     origin-clean, so its bitmap stays origin-clean.
        Some(RenderingContext::WebGLRenderingContext(_) | RenderingContext::WebGL2RenderingContext(_)) => true,
        None => mode != CanvasContextMode::Placeholder || !presentation(this.cell()).placeholder_frame_is_tainted.get(),
    }
}

/// A copy of the bitmap of the canvas element, or None if it has no pixels. Nothing presents the bitmap, so the drawing
/// buffer of a WebGL context keeps its contents.
pub(crate) fn frame(this: &DomNode, read_in: ReadIn) -> Option<ImageFrameHandle> {
    let size = bitmap_size(this);
    let (mode, context) = context_of(this);
    let bitmap = match &context {
        Some(RenderingContext::CanvasRenderingContext2D(context)) => CanvasBitmap::TwoD(context),
        Some(RenderingContext::WebGLRenderingContext(context)) => CanvasBitmap::WebGL(context),
        Some(RenderingContext::WebGL2RenderingContext(context)) => CanvasBitmap::WebGL(context),
        Some(RenderingContext::ImageBitmapRenderingContext(context)) => CanvasBitmap::BitmapRenderer(context),
        None => {
            if mode == CanvasContextMode::Placeholder
                && !size.is_empty()
                && let Some(frame) = placeholder_frame(this, size)
            {
                return Some(frame);
            }
            CanvasBitmap::Nothing
        }
    };
    bitmap.read(size, read_in)
}

/// A copy of the bitmap of the canvas element, which is presented first, or None if it has no pixels.
pub(crate) fn presented_frame(this: &DomNode) -> Option<ImageFrameHandle> {
    prepare_for_compositing(this);
    frame(this, ReadIn::ColorSpaceOfContext)
}

/// A copy of the last frame that the OffscreenCanvas of the placeholder canvas element committed, if it has the size.
fn placeholder_frame(this: &DomNode, size: IntSize) -> Option<ImageFrameHandle> {
    let IntSize { width, height } = size;
    let presentation = presentation(this.cell());
    let canvas_id = CanvasId(presentation.placeholder_canvas_id.get()?);
    let byte_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    let pixels = SharedBuffer::create(byte_count)?;
    let response = compositor_connection(this)?.request(GetPlaceholderCanvasPixels {
        canvas_id,
        rect: IntRect::new(0, 0, width, height),
        pixels: pixels.for_message(),
    })?;
    presentation.placeholder_frame_is_tainted.set(!response.origin_clean);
    if response.size != size {
        return None;
    }
    pixels.into_image_frame(width, height, AlphaType::Premultiplied, ColorSpace::Srgb)
}

/// Makes the token that links an OffscreenCanvas to the placeholder canvas element.
fn link_placeholder(this: &DomNode) -> PlaceholderToken {
    let mut bytes = [[0; size_of::<u64>()]; 2];
    ak::fill_with_random(bytes.as_flattened_mut());
    let [high, low] = bytes.map(u64::from_ne_bytes);
    let token = PlaceholderToken { high, low };
    presentation(this.cell()).placeholder_token.set(Some(token));
    // SAFETY: The node is a live cell.
    let weak = unsafe { WeakImpl::for_cell(NonNull::from(this.cell()).cast()) };
    PLACEHOLDER_CANVAS_ELEMENTS.with_borrow_mut(|elements| elements.insert(token, weak));
    allocate_placeholder(this, token);
    token
}

/// Gives the placeholder canvas element a canvas in the Compositor, unless there is none yet or anymore.
fn allocate_placeholder(this: &DomNode, token: PlaceholderToken) {
    let presentation = presentation(this.cell());
    let Some(response) = compositor_connection(this).and_then(|connection| {
        connection.request(AllocatePlaceholderCanvas {
            token,
            size: bitmap_size(this),
            origin_clean: !presentation.placeholder_frame_is_tainted.get(),
        })
    }) else {
        return;
    };
    presentation.placeholder_canvas_id.set(Some(response.canvas_id.0));
    let canvas = Canvas::Element(NonNull::from(this.cell()).cast());
    canvas.did_create_backing_storage();
    canvas.did_change_content();
}

fn for_each_placeholder(visit: impl Fn(&DomNode, PlaceholderToken)) {
    let tokens: Vec<_> = PLACEHOLDER_CANVAS_ELEMENTS.with_borrow(|elements| elements.keys().copied().collect());
    for token in tokens {
        let cell = PLACEHOLDER_CANVAS_ELEMENTS.with_borrow(|elements| elements.get(&token).and_then(WeakImpl::cell));
        if let Some(cell) = cell {
            // SAFETY: The weak reference names a live canvas element.
            visit(&element_from(unsafe { cell.cast().as_ref() }), token);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_lose_placeholder_canvases_of_this_thread() {
    for_each_placeholder(|canvas, _| presentation(canvas.cell()).placeholder_canvas_id.set(None));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_restore_placeholder_canvases_of_this_thread() {
    for_each_placeholder(|canvas, token| {
        if presentation(canvas.cell()).placeholder_canvas_id.get().is_none() {
            allocate_placeholder(canvas, token);
        }
    });
}

fn presentation(canvas: &NodeCell) -> &CanvasPresentation {
    dom_bindings::canvas_presentation(main_thread(), canvas)
}

fn push_paint_facts(this: &DomNode) {
    dom_bindings::push_canvas_paint_facts(main_thread(), this.cell());
}

/// The connection of the page of the canvas element to the Compositor, if it has one.
fn compositor_connection(this: &DomNode) -> Option<&CompositorConnection> {
    // SAFETY: The node is a live canvas element, whose page keeps its connection while this runs on the main thread.
    unsafe { web_html_canvas_element_compositor_connection(this.as_ptr()).as_ref() }
}

/// Notes that the context of the canvas element drew something.
pub(crate) fn did_change_content(canvas: &NodeCell) {
    presentation(canvas).has_unpresented_content.set(true);
    dom_bindings::canvas_content_changed(main_thread(), canvas);
}

pub(crate) fn did_create_backing_storage(canvas: &NodeCell) {
    let connection = element_from(canvas);
    let connection = compositor_connection(&connection);
    dom_bindings::canvas_did_create_backing_storage(main_thread(), canvas, connection);
}

/// Whether the canvas element already has content that the next frame which shows it presents, and nothing captures the
/// canvas, so that another draw of its context has nobody to tell.
pub(crate) fn next_frame_presents_content(canvas: &NodeCell) -> bool {
    let presentation = presentation(canvas);
    presentation.has_unpresented_content.get() && !presentation.has_capture_sources()
}

/// Presents what the canvas element drew since it was presented last.
fn prepare_for_compositing(this: &DomNode) {
    let mode = context_of(this).0;
    // OPTIMIZATION: Nothing shows a 2D canvas that has no box, and its readbacks read what it drew rather than what it
    //               presented, so what it draws stays unpresented until it has a box. That spares the Compositor a
    //               copy of every frame it draws, which for a canvas that draws in memory is an upload. The rendering
    //               update lays out before it prepares canvases, so a canvas presents in the update that gives it a box.
    if mode == CanvasContextMode::TwoD && !has_layout_box(main_thread(), this.cell()) {
        return;
    }
    if mode != CanvasContextMode::None && presentation(this.cell()).has_unpresented_content.replace(false) {
        present(this);
    }
    push_paint_facts(this);
}

/// Presents what the context of the canvas element drew, whether the element has a box or not.
fn present(this: &DomNode) {
    // NB: The output bitmap of an ImageBitmapRenderingContext reaches the Compositor with the display list, as the
    //     paint facts of the canvas.
    if let Some(context) = context_2d(this) {
        context.prepare_for_compositing();
    } else if let Some(state) = context_of(this).1.as_ref().and_then(RenderingContext::webgl_state) {
        state
            .proxy
            .present_canvas_for_compositing(state.context_creation_parameters.preserve_drawing_buffer);
    }
}

/// The id of the canvas that the context of the canvas element draws into, if it draws into one.
fn canvas_id(this: &DomNode) -> Option<u64> {
    let context = context_of(this).1?;
    if let RenderingContext::CanvasRenderingContext2D(context) = context {
        return context.canvas_id().map(|canvas_id| canvas_id.0);
    }
    let state = context.webgl_state().filter(|state| !state.is_context_lost())?;
    state.proxy.canvas_id()
}

/// The id of the canvas that the context of the canvas element draws into, readied to be drawn, and whether a 2D
/// context draws into it, if it is drawn by its id.
pub(crate) fn canvas_id_to_draw(this: &DomNode) -> Option<(u64, bool)> {
    let context_2d = context_2d(this);
    match context_2d {
        Some(context) => context.ensure_backing_storage(),
        None => prepare_for_compositing(this),
    }
    canvas_id(this).map(|canvas_id| (canvas_id, context_2d.is_some()))
}

/// The id of the canvas of the 2D context of the canvas element, if it has one in sRGB, which a texture upload can copy
/// in the Compositor. Every command drawn on it so far is sent there.
pub(crate) fn canvas_id_to_upload(this: &DomNode) -> Option<u64> {
    let context = context_2d(this)?;
    // NB: The frame of a canvas in another color space is converted to sRGB, which the copy doesn't do.
    if context.context_attributes.color_space != PredefinedColorSpace::Srgb || bitmap_size(this).is_empty() {
        return None;
    }
    context.ensure_backing_storage();
    let canvas_id = context.canvas_id()?;
    context.record(|recorder| recorder.flush());
    Some(canvas_id.0)
}

/// The canvas element that C++ passes to the functions below.
fn element_from(canvas: &NodeCell) -> DomNode {
    DomNode::from(canvas)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_bitmap_size(canvas: &NodeCell, out_size: &mut IntSize) {
    *out_size = bitmap_size(&element_from(canvas));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_is_origin_clean(canvas: &NodeCell) -> bool {
    is_origin_clean(&element_from(canvas))
}

/// A copy of the bitmap of the canvas element in the color space of its context, in a Gfx::DecodedImageFrame allocated
/// with new that the caller takes over, or null if it has no pixels.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_frame(canvas: &NodeCell) -> *mut c_void {
    frame(&element_from(canvas), ReadIn::ColorSpaceOfContext)
        .map_or(core::ptr::null_mut(), |frame| frame.hand_over_copy())
}

/// The id of the canvas in the Compositor that the canvas element shows, if it shows one.
fn shown_canvas_id(this: &DomNode) -> Option<u64> {
    match context_of(this).0 {
        CanvasContextMode::None => None,
        CanvasContextMode::Placeholder => presentation(this.cell()).placeholder_canvas_id.get(),
        _ => canvas_id(this),
    }
}

/// What the canvas element shows.
pub(crate) fn shown_canvas(canvas: &NodeCell) -> ShownCanvas {
    let this = element_from(canvas);
    if let Some(RenderingContext::ImageBitmapRenderingContext(context)) = context_of(&this).1 {
        return ShownCanvas::Frame(context.raw_frame());
    }
    let content = shown_canvas_id(&this).map(|canvas_id| (canvas_id, bitmap_size(&this)));
    ShownCanvas::InCompositor(content.filter(|(_, size)| !size.is_empty()))
}

/// Whether the canvas element shows a canvas in the Compositor, whose id is written.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_canvas_id(canvas: &NodeCell, out_canvas_id: &mut u64) -> bool {
    let canvas_id = shown_canvas_id(&element_from(canvas));
    *out_canvas_id = canvas_id.unwrap_or_default();
    canvas_id.is_some()
}

/// The frame of the valid output bitmap of an ImageBitmapRenderingContext, which stays valid until the output bitmap
/// changes, or null if the canvas element has none.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_bitmap_renderer_frame(canvas: &NodeCell) -> *const c_void {
    match shown_canvas(canvas) {
        ShownCanvas::Frame(frame) => frame,
        ShownCanvas::InCompositor(_) => core::ptr::null(),
    }
}

/// Gives the bitmap of the canvas element the size that its dimensions have now, and resets its context.
pub(crate) fn canvas_dimensions_changed(canvas: &NodeCell) {
    let canvas = element_from(canvas);
    let size = bitmap_size(&canvas);
    // NB: A blank output bitmap of an ImageBitmapRenderingContext takes the size of the canvas when something reads it,
    //     and a valid one keeps the size of its bitmap data.
    if let Some(context) = context_2d(&canvas) {
        context.set_size(size);
        context.reset_to_default_state();
    } else if let Some(state) = context_of(&canvas).1.as_ref().and_then(RenderingContext::webgl_state) {
        state.resize_drawing_buffer(size);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_prepare_for_compositing(canvas: &NodeCell) {
    prepare_for_compositing(&element_from(canvas));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_present(canvas: &NodeCell) {
    present(&element_from(canvas));
}

/// Sends what the WebGL context of the canvas element drew to the Compositor. Returns whether it has one.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_flush_webgl_commands(canvas: &NodeCell) -> bool {
    let context = context_of(&element_from(canvas)).1;
    let state = context.as_ref().and_then(RenderingContext::webgl_state);
    if let Some(state) = state {
        state.proxy.flush_commands();
    }
    state.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_ensure_backing_storage(canvas: &NodeCell) {
    if let Some(context) = context_2d(&element_from(canvas)) {
        context.ensure_backing_storage();
    }
}

/// Gives up the canvas of the canvas element in the Compositor, as nothing reaches the element anymore.
pub(crate) fn finalize_canvas(canvas: &NodeCell) {
    let canvas = element_from(canvas);
    if let Some(context) = context_2d(&canvas) {
        context.finalize_backing_storage();
    } else if let Some(token) = presentation(canvas.cell()).placeholder_token.get() {
        PLACEHOLDER_CANVAS_ELEMENTS.with_borrow_mut(|elements| elements.remove(&token));
        if let Some(connection) = compositor_connection(&canvas) {
            connection.post(ReleasePlaceholderCanvas { token });
        }
    }
}

/// Tells the placeholder canvas element with the token, unless it is gone, of a frame that was committed to it.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_placeholder_canvas_frame_committed(high: u64, low: u64, size: IntSize, origin_clean: bool) {
    let token = PlaceholderToken { high, low };
    let cell = PLACEHOLDER_CANVAS_ELEMENTS.with_borrow(|elements| elements.get(&token).and_then(WeakImpl::cell));
    let Some(cell) = cell else {
        return;
    };
    // SAFETY: The weak reference names a live canvas element.
    let canvas = unsafe { cell.cast().as_ref() };
    presentation(canvas).placeholder_frame_is_tainted.set(!origin_clean);
    dom_bindings::placeholder_canvas_frame_committed(main_thread(), canvas, size);
}

/// https://html.spec.whatwg.org/multipage/canvas.html#attr-canvas-width
fn set_dimension(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    attribute: ReflectedAttribute,
    value: u32,
    default_value: u32,
) -> WebIdlResult<()> {
    // When setting the value of the width or height attribute, if the context mode of the canvas element is set to
    // placeholder, the user agent must throw an "InvalidStateError" DOMException and leave the attribute's value
    // unchanged.
    if context_of(this).0 == CanvasContextMode::Placeholder {
        return Err(Exception::dom(
            "InvalidStateError",
            "Cannot resize a placeholder canvas",
        ));
    }

    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
    let value = if value > 2147483647 { default_value } else { value };
    dom_bindings::set_reflected_attribute(cx, this.cell(), attribute, Utf16String::from_utf8(&value.to_string()));
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
pub(crate) fn width(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::canvas_width(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
pub(crate) fn set_width(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    const WIDTH: ReflectedAttribute = ReflectedAttribute::new("width");
    set_dimension(this, cx, WIDTH, value, 300)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
pub(crate) fn height(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(dom_bindings::canvas_height(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
pub(crate) fn set_height(this: &DomNode, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    const HEIGHT: ReflectedAttribute = ReflectedAttribute::new("height");
    set_dimension(this, cx, HEIGHT, value, 150)
}

/// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
pub(crate) fn capture_stream(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    frame_request_rate: Option<f64>,
) -> WebIdlResult<Ref<MediaStream>> {
    // This method throws a NotSupportedError if frameRequestRate is negative.
    if frame_request_rate.is_some_and(|rate| rate < 0.0 || rate.is_nan()) {
        return Err(Exception::dom("NotSupportedError", "The frame rate can't be negative"));
    }

    // This method throws a SecurityError exception if the canvas is not origin-clean.
    // SAFETY: The node is a live canvas element.
    let stream = unsafe {
        web_html_canvas_element_capture_stream(
            this.as_ptr(),
            frame_request_rate.is_some(),
            frame_request_rate.unwrap_or_default(),
        )
    };
    if stream.is_null() {
        return Err(Exception::dom("SecurityError", "Canvas is not origin-clean"));
    }

    // SAFETY: LibWeb returns the live cell of a MediaStream.
    Ok(unsafe { cell_from_abi(stream) })
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-getcontext
pub(crate) fn get_context(
    this: &DomNode,
    cx: &mut BrandedCallContext<'_>,
    context_id: Utf16String,
    options: world::Value<'_>,
) -> WebIdlResult<Option<RenderingContext>> {
    // NB: The WebGL spec says "experimental-webgl" is also acceptable and must be equivalent to "webgl". Other engines
    //     accept this, so we do too.
    let context_id = if context_id == "experimental-webgl" {
        Utf16String::from_ascii(b"webgl")
    } else {
        context_id
    };
    let (settings_type, requested_mode) = if context_id == "2d" {
        (
            RenderingContextSettingsType::CanvasRenderingContext2DSettings,
            CanvasContextMode::TwoD,
        )
    } else if context_id == "bitmaprenderer" {
        (
            RenderingContextSettingsType::ImageBitmapRenderingContextSettings,
            CanvasContextMode::BitmapRenderer,
        )
    } else if context_id == "webgl" {
        (
            RenderingContextSettingsType::WebGLContextAttributes,
            CanvasContextMode::WebGL,
        )
    } else if context_id == "webgl2" {
        (
            RenderingContextSettingsType::WebGLContextAttributes,
            CanvasContextMode::WebGL2,
        )
    } else {
        (RenderingContextSettingsType::None, CanvasContextMode::None)
    };

    // 1. Let settings be the result of converting rendering context options given contextId and options.
    let settings = convert_rendering_context_options(cx.vm(), settings_type, options.raw())?;

    // 2. Run the steps in the cell of the following table whose column header matches this's context mode and whose
    //    row header matches contextId:
    // NB: See the spec for the full table.
    let (mode, bound_context) = context_of(this);
    if mode == CanvasContextMode::Placeholder {
        return Err(Exception::dom(
            "InvalidStateError",
            "Canvas has transferred control to an OffscreenCanvas",
        ));
    }
    if requested_mode == CanvasContextMode::None {
        return Ok(None);
    }

    let context = if mode == CanvasContextMode::None {
        let vm = cx.vm();
        let canvas = Canvas::Element(NonNull::new(this.as_ptr()).expect("a node is not null"));
        let context = match requested_mode {
            CanvasContextMode::TwoD => {
                // 1. Let context be the result of running the 2D context creation algorithm given this and options.
                RenderingContext::CanvasRenderingContext2D(create_on_screen_context(
                    vm,
                    canvas,
                    settings.canvas_2d_settings(),
                    bitmap_size(this),
                ))
            }
            CanvasContextMode::BitmapRenderer => {
                // 1. Let context be the result of running the ImageBitmapRenderingContext creation algorithm given
                //    this and options.
                let alpha = settings.bitmap_renderer_settings().alpha;
                RenderingContext::ImageBitmapRenderingContext(allocate(vm, |defer_gc| {
                    ImageBitmapRenderingContext::new(defer_gc, canvas, alpha)
                }))
            }
            _ => {
                // 1. Let context be the result of following the instructions given in the WebGL specifications'
                //    Context Creation sections. [WEBGL]
                let version = if requested_mode == CanvasContextMode::WebGL {
                    WebGLVersion::WebGL1
                } else {
                    WebGLVersion::WebGL2
                };
                // 2. If context is null, then return null; otherwise set this's context mode to webgl or webgl2.
                match create_context(vm, canvas, version, settings.webgl_attributes()) {
                    Some(ContextRef::WebGL1(context)) => RenderingContext::WebGLRenderingContext(context),
                    Some(ContextRef::WebGL2(context)) => RenderingContext::WebGL2RenderingContext(context),
                    None => return Ok(None),
                }
            }
        };
        // 2. Set this's context mode to the mode of the context.
        let context_cell = match context {
            RenderingContext::CanvasRenderingContext2D(context) => cell_into_abi(context),
            RenderingContext::ImageBitmapRenderingContext(context) => cell_into_abi(context),
            RenderingContext::WebGLRenderingContext(context) => cell_into_abi(context),
            RenderingContext::WebGL2RenderingContext(context) => cell_into_abi(context),
        };
        dom_bindings::set_canvas_context(&*cx, this.cell(), requested_mode, NonNull::new(context_cell));
        // NB: Paint timing reads from the facts whether the canvas has a context.
        push_paint_facts(this);
        // 3. Return context.
        context
    } else if mode == requested_mode {
        // Return the same object as was returned the last time the method was invoked with this same first argument.
        return Ok(bound_context);
    } else {
        // Return null.
        return Ok(None);
    };
    Ok(Some(context))
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-transfercontroltooffscreen
pub(crate) fn transfer_control_to_offscreen(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<OffscreenCanvas>> {
    // 1. If this canvas element's context mode is not set to none, throw an "InvalidStateError" DOMException.
    if context_of(this).0 != CanvasContextMode::None {
        return Err(Exception::dom(
            "InvalidStateError",
            "Canvas already has a rendering context",
        ));
    }

    // NB: The placeholder canvas element of offscreenCanvas is linked to it through a canvas in the Compositor, which
    //     is allocated first. Nothing can tell that the context mode of this canvas element is set to placeholder before
    //     that.
    dom_bindings::set_canvas_context(cx, this.cell(), CanvasContextMode::Placeholder, None);
    let placeholder_token = link_placeholder(this);

    // 2. Let offscreenCanvas be a new OffscreenCanvas object with its width and height equal to the values of the
    //    width and height content attributes of this canvas element.
    // NB: offscreenCanvas renders with the environment of the current document of this canvas element, which finds
    //     the page, the fonts and the task queue. Only the wrapper is created in the realm of the call.
    let environment_realm = realm_of_node_document(this.cell());
    let offscreen_canvas = OffscreenCanvas::create(
        cx.vm(),
        cx.realm(),
        environment_realm,
        u64::from(dom_bindings::canvas_width(cx, this.cell())),
        u64::from(dom_bindings::canvas_height(cx, this.cell())),
    );

    // 3. Set the placeholder canvas element of offscreenCanvas to a weak reference to this canvas element.
    offscreen_canvas.set_placeholder_token(placeholder_token);

    // 4. Set this canvas element's context mode to placeholder.
    // NB: See above.

    // FIXME: 5. Set offscreenCanvas's inherited language and direction to the language and direction of this canvas
    //           element.

    // 6. Return offscreenCanvas.
    Ok(offscreen_canvas)
}

/// The quality that the serialization of the bitmap as a file is passed.
/// NB: The serialization only treats a quality that is a Number as the desired quality level,
///     https://html.spec.whatwg.org/multipage/canvas.html#a-serialisation-of-the-bitmap-as-a-file
fn quality_if_number(quality: Option<world::Value<'_>>) -> Option<f64> {
    quality
        .map(world::Value::raw)
        .filter(|quality| quality.is_number())
        .map(|quality| quality.as_f64())
}

/// A copy of the bitmap of the canvas element for a serialization of it as a file of the type, or None if it has no
/// pixels. Throws a "SecurityError" DOMException if the bitmap is not origin-clean.
fn copy_of_bitmap(this: &DomNode, r#type: &Utf16String) -> WebIdlResult<Option<ImageFrameHandle>> {
    let security_error = || Exception::dom("SecurityError", "Canvas is not origin-clean");
    if !is_origin_clean(this) {
        return Err(security_error());
    }
    // NB: Every type can carry the ICC profile of the output bitmap of an ImageBitmapRenderingContext.
    let read_in = if context_of(this).0 == CanvasContextMode::BitmapRenderer {
        ReadIn::ColorSpaceOfContext
    } else {
        read_in_for_serialization(r#type)
    };
    let frame = frame(this, read_in);
    // NB: Reading the bitmap of a placeholder canvas element tells whether it is origin-clean.
    if !is_origin_clean(this) {
        return Err(security_error());
    }
    Ok(frame)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-todataurl
pub(crate) fn to_data_url(
    this: &DomNode,
    _: &mut BrandedCallContext<'_>,
    r#type: Utf16String,
    quality: Option<world::Value<'_>>,
) -> WebIdlResult<UsvString> {
    // 1. If this canvas element's bitmap's origin-clean flag is set to false, then throw a "SecurityError"
    //    DOMException.
    // 2. If this canvas element's bitmap has no pixels (i.e. either its horizontal dimension or its vertical dimension
    //    is zero), then return the string "data:,". (This is the shortest data: URL; it represents the empty string in
    //    a text/plain resource.)
    let Some(bitmap) = copy_of_bitmap(this, &r#type)? else {
        return Ok(UsvString::from_ascii(b"data:,"));
    };

    // 3. Let file be a serialization of this canvas element's bitmap as a file, passing type and quality if given.
    // OPTIMIZATION: Write the data URL in one allocation while the encoder lends us the file.
    let file = serialize_bitmap(&bitmap, &r#type, quality_if_number(quality), |bytes, mime_type| {
        let prefix = format!("data:{mime_type};base64,");
        base64::encode_with_affixes(&prefix, bytes, "", libjs_rust::api::max_js_string_length())
    });

    // 4. If file is null, then return "data:,".
    let Some(url) = file.flatten() else {
        return Ok(UsvString::from_ascii(b"data:,"));
    };

    // 5. Return a data: URL representing file. [RFC2397]
    Ok(UsvString::from_ascii_string(url))
}

/// The bytes of an encoded file, and its type.
type EncodedFile = (Vec<u8>, &'static str);

/// What the steps of toBlob() in parallel and its task hold.
#[derive(Clone, Trace)]
struct BlobSerialization {
    canvas: DomNode,
    callback: CallbackFunction,
    #[gc(untraced)]
    result: Option<ImageFrameHandle>,
    /// The file, until the task takes it. The task runs with a clone of what it captures, which shares the file
    /// rather than copying its bytes.
    #[gc(untraced)]
    file: std::rc::Rc<core::cell::Cell<Option<EncodedFile>>>,
    #[gc(untraced)]
    r#type: Utf16String,
    #[gc(untraced)]
    quality: Option<f64>,
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-toblob
pub(crate) fn to_blob(
    this: &DomNode,
    cx: &mut BrandedCallContext<'_>,
    callback: CallbackFunction,
    r#type: Utf16String,
    quality: Option<world::Value<'_>>,
) -> WebIdlResult<()> {
    // 1. If this canvas element's bitmap's origin-clean flag is set to false, then throw a "SecurityError"
    //    DOMException.
    // 2. Let result be null.
    // 3. If this canvas element's bitmap has pixels (i.e., neither its horizontal dimension nor its vertical dimension
    //    is zero), then set result to a copy of this canvas element's bitmap.
    let result = copy_of_bitmap(this, &r#type)?;

    // 4. Run these steps in parallel:
    let serialization = BlobSerialization {
        canvas: *this,
        callback,
        result,
        file: std::rc::Rc::default(),
        r#type,
        quality: quality_if_number(quality),
    };
    deferred_invoke(cx.vm(), serialization, |vm, mut serialization| {
        // 1. If result is non-null, then set result to a serialization of result as a file with type and quality if
        //    given.
        serialization.file.set(serialization.result.take().and_then(|result| {
            serialize_bitmap(
                &result,
                &serialization.r#type,
                serialization.quality,
                |bytes, mime_type| (bytes.to_vec(), mime_type),
            )
        }));

        // 2. Queue an element task on the canvas blob serialization task source given the canvas element to run these
        //    steps:
        let canvas = serialization.canvas.as_ptr();
        let cell = pending_steps(vm, serialization, |vm, serialization| {
            // 1. If result is non-null, then set result to a new Blob object, created in the relevant realm of this
            //    canvas element, representing result. [FILEAPI]
            // NB: The Blob is wrapped in the realm of the callback, which is that of the world of the caller.
            let result = serialization
                .file
                .take()
                .map(|(bytes, mime_type)| allocate(vm, |_| Blob::new(bytes, Utf16String::from_utf8(mime_type))));

            // 2. Invoke callback with « result » and "report".
            serialization.callback.invoke_and_report(vm, (), (result,));
        });
        // SAFETY: The canvas element and the cell are live.
        unsafe { web_html_canvas_element_queue_blob_serialization_task(canvas, cell, run_pending_steps) };
    });
    Ok(())
}
