/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCanvasElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use core::ffi::c_void;

use ak::{Base64Alphabet, Utf16String, Utf16StringUnits, encode_base64};
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{ThrowCompletionOr, Trace, Value, Vm};
use libweb_rust::dom::bindings::HookException;

use crate::bindings::callback::CallbackFunction;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FromJs;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::interface::{Ref, allocate, cell_if_abi, wrap};
use crate::bindings::promise::{deferred_invoke, pending_steps, run_pending_steps};
use crate::bindings::{CallContext, Exception, WebIdlResult};
use crate::file_api::blob::Blob;
use crate::html::canvas_rendering_context2d::CanvasRenderingContext2D;
#[cfg(web_idl_bindings)]
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
#[cfg(web_idl_bindings)]
use crate::html::image_bitmap_rendering_context_settings::ImageBitmapRenderingContextSettings;
use crate::html::offscreen_canvas::serialize_bitmap;
use crate::web_gl::exports::ContextAttributes;
use crate::web_gl::web_gl_rendering_context::WebGLRenderingContext;
#[cfg(web_idl_bindings)]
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

    /// Queues an element task on the canvas blob serialization task source given the canvas element, which runs the
    /// steps with the cell.
    fn web_html_canvas_element_queue_blob_serialization_task(
        canvas: *mut c_void,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );

    /// The steps of getContext() in Libraries/LibWeb/HTML/HTMLCanvasElement.cpp after the conversion of its options,
    /// given the settings. Writes the cell of the context, or null for none, or returns false with what the steps threw
    /// in the slot of the exception.
    fn web_html_canvas_element_get_context(
        exception: *mut HookException,
        canvas: *mut c_void,
        r#type: usize,
        settings: &RenderingContextSettings,
        context: &mut *mut c_void,
    ) -> bool;
}

/// https://html.spec.whatwg.org/multipage/canvas.html#renderingcontext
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

/// The result of converting rendering context options, in the layout of Web::HTML::RenderingContextSettingsFromRust,
/// which the C++ steps of getContext() take. `kind` says which dictionary it is, numbered as
/// RenderingContextSettingsType is, with 0 for null; the members of the other dictionaries are unused.
#[repr(C)]
pub(crate) struct RenderingContextSettings {
    kind: u8,
    alpha: bool,
    desynchronized: bool,
    color_space: u8,
    color_type: u8,
    will_read_frequently: bool,
    context_attributes: ContextAttributes,
}

impl RenderingContextSettings {
    /// The settings, which are a CanvasRenderingContext2DSettings.
    pub(crate) fn canvas_2d_settings(
        &self,
    ) -> crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings {
        use crate::html::canvas_rendering_context2d_settings::{CanvasColorType, CanvasRenderingContext2DSettings};
        use crate::html::predefined_color_space::PredefinedColorSpace;
        CanvasRenderingContext2DSettings {
            alpha: self.alpha,
            desynchronized: self.desynchronized,
            color_space: PredefinedColorSpace::from_u8(self.color_space).expect("the conversion writes a color space"),
            color_type: CanvasColorType::from_u8(self.color_type).expect("the conversion writes a color type"),
            will_read_frequently: self.will_read_frequently,
        }
    }

    /// The settings, which are a WebGLContextAttributes.
    pub(crate) fn webgl_attributes(&self) -> crate::web_gl::web_gl_rendering_context_base::WebGLContextAttributes {
        self.context_attributes.into()
    }

    fn null() -> Self {
        Self {
            kind: 0,
            alpha: false,
            desynchronized: false,
            color_space: 0,
            color_type: 0,
            will_read_frequently: false,
            context_attributes: ContextAttributes::default(),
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
    let mut settings = RenderingContextSettings::null();
    #[cfg(web_idl_bindings)]
    match settings_type {
        // 3. If contextId is "2d", then return the result of converting options to the dictionary type
        //    CanvasRenderingContext2DSettings.
        RenderingContextSettingsType::CanvasRenderingContext2DSettings => {
            let converted = CanvasRenderingContext2DSettings::from_js(vm, options)?;
            settings.kind = 1;
            settings.alpha = converted.alpha;
            settings.desynchronized = converted.desynchronized;
            settings.color_space = converted.color_space as u8;
            settings.color_type = converted.color_type as u8;
            settings.will_read_frequently = converted.will_read_frequently;
        }
        // 4. If contextId is "bitmaprenderer", then return the result of converting options to the dictionary type
        //    ImageBitmapRenderingContextSettings.
        RenderingContextSettingsType::ImageBitmapRenderingContextSettings => {
            let converted = ImageBitmapRenderingContextSettings::from_js(vm, options)?;
            settings.kind = 2;
            settings.alpha = converted.alpha;
        }
        // 5. If contextId is "webgl" or "webgl2", then return the result of converting options to the dictionary type
        //    WebGLContextAttributes.
        RenderingContextSettingsType::WebGLContextAttributes => {
            settings.kind = 3;
            settings.context_attributes = WebGLContextAttributes::from_js(vm, options)?.into();
        }
        // 6. Return null.
        RenderingContextSettingsType::None => {}
    }
    #[cfg(web_idl_bindings)]
    Ok(settings)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-getcontext
pub(crate) fn get_context(
    this: &DomNode,
    cx: &mut CallContext,
    context_id: Utf16String,
    options: Value,
) -> WebIdlResult<Option<RenderingContext>> {
    // NB: The WebGL spec says "experimental-webgl" is also acceptable and must be equivalent to "webgl". Other engines
    //     accept this, so we do too.
    let context_id = if context_id == "experimental-webgl" {
        Utf16String::from_ascii(b"webgl")
    } else {
        context_id
    };
    let settings_type = if context_id == "2d" {
        RenderingContextSettingsType::CanvasRenderingContext2DSettings
    } else if context_id == "bitmaprenderer" {
        RenderingContextSettingsType::ImageBitmapRenderingContextSettings
    } else if context_id == "webgl" || context_id == "webgl2" {
        RenderingContextSettingsType::WebGLContextAttributes
    } else {
        RenderingContextSettingsType::None
    };

    // 1. Let settings be the result of converting rendering context options given contextId and options.
    let settings = convert_rendering_context_options(cx.vm(), settings_type, options)?;

    // 2. Run the steps in the cell of the following table whose column header matches this's context mode and whose
    //    row header matches contextId:
    // NB: The C++ steps run the table.
    let mut exception = HookException::new();
    let mut context = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the node is a live canvas element, and the call borrows the context id and
    //         the settings.
    if !unsafe {
        web_html_canvas_element_get_context(
            &raw mut exception,
            this.as_ptr(),
            context_id.raw_identity(),
            &settings,
            &mut context,
        )
    } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    if context.is_null() {
        return Ok(None);
    }
    // NB: The steps return a context of the type that the context id names.
    // SAFETY: The steps return a live context.
    Ok(Some(unsafe {
        match settings_type {
            RenderingContextSettingsType::CanvasRenderingContext2DSettings => {
                RenderingContext::CanvasRenderingContext2D(cell_if_abi(context).expect("a 2D context"))
            }
            RenderingContextSettingsType::ImageBitmapRenderingContextSettings => {
                RenderingContext::ImageBitmapRenderingContext(cell_if_abi(context).expect("a bitmap renderer context"))
            }
            RenderingContextSettingsType::WebGLContextAttributes if context_id == "webgl" => {
                RenderingContext::WebGLRenderingContext(cell_if_abi(context).expect("a WebGL context"))
            }
            RenderingContextSettingsType::WebGLContextAttributes => {
                RenderingContext::WebGL2RenderingContext(cell_if_abi(context).expect("a WebGL 2 context"))
            }
            RenderingContextSettingsType::None => unreachable!("the steps return null for an unknown context id"),
        }
    }))
}

/// The quality that the serialization of the bitmap as a file is passed.
/// NB: The serialization only treats a quality that is a Number as the desired quality level,
///     https://html.spec.whatwg.org/multipage/canvas.html#a-serialisation-of-the-bitmap-as-a-file
fn quality_if_number(quality: Option<Value>) -> Option<f64> {
    quality
        .filter(|quality| quality.is_number())
        .map(|quality| quality.as_f64())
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
    _: &mut CallContext,
    r#type: Utf16String,
    quality: Option<Value>,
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
    cx: &mut CallContext,
    callback: CallbackFunction,
    r#type: Utf16String,
    quality: Option<Value>,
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
            // NB: The Blob is created in the associated realm of the callback, which is that of the world of the
            //     caller.
            let result = match serialization.file.take() {
                Some((bytes, mime_type)) => {
                    let blob = allocate(vm, |_| Blob::new(bytes, Utf16String::from_utf8(mime_type)));
                    let cx = CallContext::new(vm, serialization.callback.associated_realm());
                    Value::from_object(wrap(&cx, blob))
                }
                None => Value::NULL,
            };

            // 2. Invoke callback with « result » and "report".
            serialization.callback.invoke_and_report(vm, &[result]);
        });
        // SAFETY: The canvas element and the cell are live.
        unsafe { web_html_canvas_element_queue_blob_serialization_task(canvas, cell, run_pending_steps) };
    });
    Ok(())
}
