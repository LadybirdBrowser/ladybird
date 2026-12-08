/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCanvasElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{ThrowCompletionOr, Value, Vm};
use libweb_rust::dom::bindings::HookException;

use crate::bindings::callback::CallbackFunction;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FromJs;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::interface::{Ref, cell_if_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::canvas_rendering_context2d::CanvasRenderingContext2D;
#[cfg(web_idl_bindings)]
use crate::html::canvas_rendering_context2d_settings::CanvasRenderingContext2DSettings;
use crate::html::image_bitmap_rendering_context::ImageBitmapRenderingContext;
#[cfg(web_idl_bindings)]
use crate::html::image_bitmap_rendering_context_settings::ImageBitmapRenderingContextSettings;
use crate::web_gl::exports::ContextAttributes;
use crate::web_gl::web_gl_rendering_context::WebGLRenderingContext;
#[cfg(web_idl_bindings)]
use crate::web_gl::web_gl_rendering_context_base::WebGLContextAttributes;
use crate::web_gl::web_gl2_rendering_context::WebGL2RenderingContext;

unsafe extern "C" {
    /// The steps of toDataURL() in Libraries/LibWeb/HTML/HTMLCanvasElement.cpp, given the quality if it is a number.
    /// Returns the AK::Utf16String of the URL, whose reference the caller takes over, or 0 with what the steps threw in
    /// the slot of the exception.
    fn web_html_canvas_element_to_data_url(
        exception: *mut HookException,
        canvas: *mut c_void,
        r#type: usize,
        has_quality: bool,
        quality: f64,
    ) -> usize;

    /// The steps of toBlob() in Libraries/LibWeb/HTML/HTMLCanvasElement.cpp, given the WebIDL::CallbackType of the
    /// callback and the quality if it is a number. Returns false with what the steps threw in the slot of the
    /// exception.
    fn web_html_canvas_element_to_blob(
        exception: *mut HookException,
        canvas: *mut c_void,
        callback: *mut c_void,
        r#type: usize,
        has_quality: bool,
        quality: f64,
    ) -> bool;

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
fn quality_if_number(quality: Option<Value>) -> (bool, f64) {
    match quality {
        Some(quality) if quality.is_number() => (true, quality.as_f64()),
        _ => (false, 0.0),
    }
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-todataurl
pub(crate) fn to_data_url(
    this: &DomNode,
    cx: &mut CallContext,
    r#type: Utf16String,
    quality: Option<Value>,
) -> WebIdlResult<UsvString> {
    let (has_quality, quality) = quality_if_number(quality);
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the node is a live canvas element, and the call borrows the type.
    let url = unsafe {
        web_html_canvas_element_to_data_url(
            &raw mut exception,
            this.as_ptr(),
            r#type.raw_identity(),
            has_quality,
            quality,
        )
    };
    if url == 0 {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: The steps hand over a reference to the URL.
    Ok(UsvString::from_utf16_string(&unsafe {
        Utf16String::from_raw_owned(url)
    }))
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-toblob
pub(crate) fn to_blob(
    this: &DomNode,
    cx: &mut CallContext,
    callback: CallbackFunction,
    r#type: Utf16String,
    quality: Option<Value>,
) -> WebIdlResult<()> {
    let (has_quality, quality) = quality_if_number(quality);
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the node is a live canvas element, the callback is live, and the call
    //         borrows the type.
    if !unsafe {
        web_html_canvas_element_to_blob(
            &raw mut exception,
            this.as_ptr(),
            callback.as_ptr(),
            r#type.raw_identity(),
            has_quality,
            quality,
        )
    } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}
