/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCanvasElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-element

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Value;
use libweb_rust::dom::bindings::HookException;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::{CallContext, WebIdlResult};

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
