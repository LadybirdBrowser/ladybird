/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCanvasElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Base64Alphabet, Utf16String, Utf16StringUnits, encode_base64};
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{ThrowCompletionOr, Trace, Value, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::callback::CallbackFunction;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FromJs;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, allocate, cell_from_abi, cell_if_abi, cell_into_abi};
use crate::bindings::promise::{deferred_invoke, pending_steps, run_pending_steps};
use crate::bindings::services::web_bindings_relevant_settings_object_of_node_document;
use crate::bindings::world::{self, BrandedCallContext};
use crate::bindings::{Exception, WebIdlResult};
use crate::canvas_2d::canvas::Canvas as Canvas2D;
use crate::canvas_2d::exports::create_on_screen_context;
use crate::file_api::blob::Blob;
use crate::html::canvas_rendering_context2d::CanvasRenderingContext2D;
use crate::html::canvas_rendering_context2d_settings::{CanvasColorType, CanvasRenderingContext2DSettings};
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use crate::html::image_bitmap_rendering_context_settings::ImageBitmapRenderingContextSettings;
use crate::html::offscreen_canvas::{OffscreenCanvas, PlaceholderLink, serialize_bitmap};
use crate::html::predefined_color_space::PredefinedColorSpace;
use crate::media_capture::media_stream::MediaStream;
use crate::web_gl::canvas::Canvas as WebGLCanvas;
use crate::web_gl::exports::create_context;
use crate::web_gl::state::{ContextRef, WebGLVersion};
use crate::web_gl::web_gl_rendering_context::WebGLRenderingContext;
use crate::web_gl::web_gl_rendering_context_base::WebGLContextAttributes;
use crate::web_gl::web_gl2_rendering_context::WebGL2RenderingContext;

unsafe extern "C" {
    /// A copy of the bitmap of the canvas element, as a serialization of it as a file of the type takes it, in the
    /// Gfx::DecodedImageFrame allocated with new that it writes, or null if the bitmap has no pixels. Returns false if
    /// the bitmap is not origin-clean, before or after it is copied.
    fn web_html_canvas_element_frame_for_serialization(
        canvas: *mut c_void,
        r#type: usize,
        out_frame: *mut *mut c_void,
    ) -> bool;

    /// A copy of the bitmap of the canvas element, in the Gfx::DecodedImageFrame allocated with new that it returns,
    /// or null if the bitmap has no pixels. The bitmap is not presented, so the drawing buffer of a WebGL context
    /// keeps its contents.
    fn web_html_canvas_element_frame_from_surface(canvas: *mut c_void) -> *mut c_void;

    /// Queues an element task on the canvas blob serialization task source given the canvas element, which runs the
    /// steps with the cell.
    fn web_html_canvas_element_queue_blob_serialization_task(
        canvas: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// The canvas context mode of the canvas element, and its Web::HTML::CanvasHost, its context if it has one, and
    /// the size of its bitmap.
    fn web_html_canvas_element_context(canvas: *mut c_void, out_context: *mut CanvasElementContext);

    /// Binds the context, which is of the canvas context mode, to the canvas element, whose canvas context mode is
    /// none.
    fn web_html_canvas_element_set_context(canvas: *mut c_void, mode: CanvasContextMode, context: *mut c_void);

    /// Sets the canvas context mode of the canvas element, whose canvas context mode is none, to placeholder, and
    /// writes the values of its width and height content attributes. Returns whether the page of the canvas element
    /// linked it to a new canvas in the Compositor, which the link written names.
    fn web_html_canvas_element_become_placeholder(
        canvas: *mut c_void,
        out_width: *mut u32,
        out_height: *mut u32,
        out_link: *mut PlaceholderLink,
    ) -> bool;

    /// The MediaStream of a new capture of the canvas element at the frame request rate, if it has one, or null if
    /// the bitmap of the canvas element is not origin-clean.
    fn web_html_canvas_element_capture_stream(
        canvas: *mut c_void,
        has_frame_request_rate: bool,
        frame_request_rate: f64,
    ) -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/canvas.html#renderingcontext
#[expect(clippy::enum_variant_names, reason = "the variants have the interfaces' names")]
pub(crate) enum RenderingContext {
    CanvasRenderingContext2D(Ref<CanvasRenderingContext2D>),
    ImageBitmapRenderingContext(Ref<ImageBitmapRenderingContext>),
    WebGLRenderingContext(Ref<WebGLRenderingContext>),
    WebGL2RenderingContext(Ref<WebGL2RenderingContext>),
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode, in the order of the C++ enum of
/// the same name.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum CanvasContextMode {
    None,
    TwoD,
    BitmapRenderer,
    WebGL,
    WebGL2,
    Placeholder,
}

/// What the canvas element tells of its context, in the layout of Web::HTML::CanvasElementContext.
#[repr(C)]
struct CanvasElementContext {
    mode: CanvasContextMode,
    /// The canvas element as a Web::HTML::CanvasHost.
    host: *mut c_void,
    /// The cell of the context, or null if the canvas context mode is none or placeholder.
    context: *mut c_void,
    width: i32,
    height: i32,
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
    fn bitmap_renderer_settings(&self) -> ImageBitmapRenderingContextSettings {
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

fn element_context(this: &DomNode) -> CanvasElementContext {
    let mut state = CanvasElementContext {
        mode: CanvasContextMode::None,
        host: core::ptr::null_mut(),
        context: core::ptr::null_mut(),
        width: 0,
        height: 0,
    };
    // SAFETY: The node is a live canvas element.
    unsafe { web_html_canvas_element_context(this.as_ptr(), &raw mut state) };
    state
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
    if element_context(this).mode == CanvasContextMode::Placeholder {
        return Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_ascii(b"Cannot resize a placeholder canvas"),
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
        return Err(Exception::Dom(
            "NotSupportedError",
            Utf16String::from_ascii(b"The frame rate can't be negative"),
        ));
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
        return Err(Exception::Dom(
            "SecurityError",
            Utf16String::from_ascii(b"Canvas is not origin-clean"),
        ));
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
    let state = element_context(this);
    if state.mode == CanvasContextMode::Placeholder {
        return Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_ascii(b"Canvas has transferred control to an OffscreenCanvas"),
        ));
    }
    if requested_mode == CanvasContextMode::None {
        return Ok(None);
    }

    let context = if state.mode == CanvasContextMode::None {
        let vm = cx.vm();
        let cell = NonNull::new(this.as_ptr()).expect("a node is not null");
        let host = NonNull::new(state.host).expect("LibWeb passes the canvas host");
        let context = match requested_mode {
            CanvasContextMode::TwoD => {
                // 1. Let context be the result of running the 2D context creation algorithm given this and options.
                let size = IntSize {
                    width: state.width,
                    height: state.height,
                };
                RenderingContext::CanvasRenderingContext2D(create_on_screen_context(
                    vm,
                    Canvas2D::Element { cell, host },
                    settings.canvas_2d_settings(),
                    size,
                ))
            }
            CanvasContextMode::BitmapRenderer => {
                // 1. Let context be the result of running the ImageBitmapRenderingContext creation algorithm given
                //    this and options.
                let alpha = settings.bitmap_renderer_settings().alpha;
                RenderingContext::ImageBitmapRenderingContext(allocate(vm, |defer_gc| {
                    ImageBitmapRenderingContext::new(defer_gc, Canvas2D::Element { cell, host }, alpha)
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
                match create_context(
                    vm,
                    WebGLCanvas::Element { cell, host },
                    version,
                    settings.webgl_attributes(),
                ) {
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
        // SAFETY: The node is a live canvas element whose canvas context mode is none, and the context is live.
        unsafe { web_html_canvas_element_set_context(this.as_ptr(), requested_mode, context_cell) };
        // 3. Return context.
        context
    } else if state.mode == requested_mode {
        // Return the same object as was returned the last time the method was invoked with this same first argument.
        // SAFETY: The canvas element holds a live context of its canvas context mode.
        unsafe {
            match requested_mode {
                CanvasContextMode::TwoD => {
                    RenderingContext::CanvasRenderingContext2D(cell_if_abi(state.context).expect("a 2D context"))
                }
                CanvasContextMode::BitmapRenderer => RenderingContext::ImageBitmapRenderingContext(
                    cell_if_abi(state.context).expect("a bitmap renderer context"),
                ),
                CanvasContextMode::WebGL => {
                    RenderingContext::WebGLRenderingContext(cell_if_abi(state.context).expect("a WebGL context"))
                }
                _ => RenderingContext::WebGL2RenderingContext(cell_if_abi(state.context).expect("a WebGL 2 context")),
            }
        }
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
    let state = element_context(this);
    if state.mode != CanvasContextMode::None {
        return Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_ascii(b"Canvas already has a rendering context"),
        ));
    }

    // NB: The placeholder canvas element of offscreenCanvas is linked to it through a canvas in the Compositor, which
    //     is allocated first so that offscreenCanvas is created with the link. Nothing can tell that the context mode
    //     of this canvas element is set to placeholder at the same time.
    let (mut width, mut height) = (0, 0);
    let mut link = PlaceholderLink {
        canvas_id: 0,
        secret: 0,
    };
    // SAFETY: The node is a live canvas element whose canvas context mode is none.
    let has_link = unsafe {
        web_html_canvas_element_become_placeholder(this.as_ptr(), &raw mut width, &raw mut height, &raw mut link)
    };

    // 2. Let offscreenCanvas be a new OffscreenCanvas object with its width and height equal to the values of the
    //    width and height content attributes of this canvas element.
    // NB: offscreenCanvas renders with the environment of the current document of this canvas element, which finds
    //     the page, the fonts and the task queue. Only the wrapper is created in the realm of the call.
    // SAFETY: The node is live, and LibWeb returns the live relevant settings object of its node document.
    let environment_realm = unsafe {
        CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(this.as_ptr()))
    }
    .realm();
    let offscreen_canvas = OffscreenCanvas::create(
        cx.vm(),
        cx.realm(),
        environment_realm,
        u64::from(width),
        u64::from(height),
    );

    // 3. Set the placeholder canvas element of offscreenCanvas to a weak reference to this canvas element.
    if has_link {
        offscreen_canvas.set_placeholder_link(link);
    }

    // 4. Set this canvas element's context mode to placeholder.
    // NB: See above.

    // FIXME: 5. Set offscreenCanvas's inherited language and direction to the language and direction of this canvas
    //           element.

    // 6. Return offscreenCanvas.
    Ok(offscreen_canvas)
}

/// Binds a new CanvasRenderingContext2D with the default settings to the canvas element, whose canvas context mode
/// is none, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_canvas_element_create_2d_context(canvas: &NodeCell) {
    // SAFETY: C++ lends a live canvas element.
    let this = unsafe { DomNode::from_cell(canvas) };
    let state = element_context(&this);
    assert!(
        state.mode == CanvasContextMode::None,
        "C++ creates the context of a canvas element without one"
    );
    let context = create_on_screen_context(
        Vm::of_this_thread(),
        Canvas2D::Element {
            cell: NonNull::new(this.as_ptr()).expect("a node is not null"),
            host: NonNull::new(state.host).expect("LibWeb passes the canvas host"),
        },
        // NB: These are the defaults of the members of CanvasRenderingContext2DSettings.
        CanvasRenderingContext2DSettings {
            alpha: true,
            desynchronized: false,
            color_space: PredefinedColorSpace::Srgb,
            color_type: CanvasColorType::Unorm8,
            will_read_frequently: false,
        },
        IntSize {
            width: state.width,
            height: state.height,
        },
    );
    // SAFETY: The node is a live canvas element whose canvas context mode is none, and the context is live.
    unsafe { web_html_canvas_element_set_context(this.as_ptr(), CanvasContextMode::TwoD, cell_into_abi(context)) };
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

/// A copy of the bitmap of the canvas element, or None if it has no pixels. Nothing presents the bitmap, so the drawing
/// buffer of a WebGL context keeps its contents.
pub(crate) fn copy_of_bitmap_without_presenting(this: &DomNode) -> Option<ImageFrameHandle> {
    // SAFETY: The node is a live canvas element.
    let frame = unsafe { web_html_canvas_element_frame_from_surface(this.as_ptr()) };
    // SAFETY: LibWeb hands over a frame that it allocated with new, or null.
    (!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) })
}

/// A copy of the bitmap of the canvas element for a serialization of it as a file of the type, or None if it has no
/// pixels. Throws a "SecurityError" DOMException if the bitmap is not origin-clean.
fn copy_of_bitmap(this: &DomNode, r#type: &Utf16String) -> WebIdlResult<Option<ImageFrameHandle>> {
    let mut frame = core::ptr::null_mut();
    // SAFETY: The node is a live canvas element, the call borrows the type, and the steps write a frame allocated with
    //         new or null.
    if !unsafe { web_html_canvas_element_frame_for_serialization(this.as_ptr(), r#type.raw_identity(), &raw mut frame) }
    {
        return Err(Exception::Dom(
            "SecurityError",
            Utf16String::from_ascii(b"Canvas is not origin-clean"),
        ));
    }
    // SAFETY: The steps hand over the frame.
    Ok((!frame.is_null()).then(|| unsafe { ImageFrameHandle::adopt(frame) }))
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
    // NB: The bytes of the file are encoded as base64 while the encoder lends them, rather than copied first.
    let file = serialize_bitmap(&bitmap, &r#type, quality_if_number(quality), |bytes| {
        encode_base64(bytes, Base64Alphabet::Base64, false)
    });

    // 4. If file is null, then return "data:,".
    let Some((encoded, mime_type)) = file else {
        return Ok(UsvString::from_ascii(b"data:,"));
    };

    // 5. Return a data: URL representing file. [RFC2397]
    let mut url = format!("data:{mime_type};base64,").into_bytes();
    match encoded.as_units() {
        Utf16StringUnits::Ascii(encoded) | Utf16StringUnits::Latin1(encoded) => url.extend_from_slice(encoded),
        Utf16StringUnits::Utf16(_) => unreachable!("base64 is ASCII"),
    }
    Ok(UsvString::from_ascii(&url))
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
            serialize_bitmap(&result, &serialization.r#type, serialization.quality, <[u8]>::to_vec)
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
