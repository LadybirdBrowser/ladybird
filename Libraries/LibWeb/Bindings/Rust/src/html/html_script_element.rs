/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLScriptElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/scripting.html#htmlscriptelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::services::{
    web_bindings_a_require_trusted_types_for_directive_was_made,
    web_bindings_encoding_parse_and_serialize_url_relative_to_node_document,
};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::relevant_global_object_of_node_document;
use crate::html::html_element::get_the_text;
use crate::trusted_types::trusted_script::TrustedScriptOrDOMString;
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{
    SCRIPT_SINK_GROUP, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string,
};

/// The setters of HTMLScriptElement that set the script text, which C++ keeps, as
/// web_html_script_element_set_script_text() takes them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum ScriptTextSetter {
    Text = 0,
    TextContent = 1,
    InnerText = 2,
}

unsafe extern "C" {
    fn web_html_script_element_set_script_text(element: *const NodeCell, setter: ScriptTextSetter, value: usize);
}

fn async_attribute() -> ReflectedAttribute {
    ReflectedAttribute::short("async").expect("async is a short string")
}

fn async_name() -> Utf16String {
    Utf16String::from_ascii(b"async")
}

fn src_attribute() -> ReflectedAttribute {
    ReflectedAttribute::short("src").expect("src is a short string")
}

/// The result of calling Get Trusted Type compliant string with expectedType, this's relevant global object, input,
/// sink, and script.
/// https://w3c.github.io/trusted-types/dist/spec/#get-trusted-type-compliant-string-algorithm
fn get_trusted_type_compliant_string_for_script(
    this: &DomNode,
    cx: &CallContext,
    expected_type: TrustedTypeName,
    input: TrustedTypeOrString,
    sink: &str,
) -> WebIdlResult<Utf16String> {
    // OPTIMIZATION: Where no require-trusted-types-for directive was ever made, no sink requires Trusted Types, and the
    //               algorithm returns stringified input.
    // SAFETY: The service only reads a flag.
    if !unsafe { web_bindings_a_require_trusted_types_for_directive_was_made() } {
        return Ok(input.stringified());
    }
    get_trusted_type_compliant_string(
        cx.vm(),
        expected_type,
        relevant_global_object_of_node_document(this),
        &input,
        &Utf16String::from_utf8(sink),
        &Utf16String::from_utf8(SCRIPT_SINK_GROUP),
    )
}

/// Sets the script text of this to `value`, the steps that follow getting the Trusted Type compliant string in the
/// setter, which C++ runs.
fn set_script_text(this: &DomNode, setter: ScriptTextSetter, value: &Utf16String) {
    // SAFETY: The node is a live HTML script element, the string is lent for the call, and the bindings run on the
    //         main thread.
    unsafe { web_html_script_element_set_script_text(this.cell(), setter, value.raw_identity()) };
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-async
pub(crate) fn r#async(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    // 1. If this's force async is true, then return true.
    // SAFETY: The node is a live HTML script element.
    if unsafe { dom_bindings::script_element_force_async(this.cell()) } {
        return Ok(true);
    }

    // 2. If this's async content attribute is present, then return true.
    // 3. Return false.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::has_attribute(this.cell(), &async_name()) })
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-async
pub(crate) fn set_async(this: &DomNode, _: &mut CallContext, value: bool) -> WebIdlResult<()> {
    // 1. Set this's force async to false.
    // SAFETY: The node is a live HTML script element.
    unsafe { dom_bindings::set_script_element_force_async(this.cell(), false) };

    // 2. If the given value is true, then set this's async content attribute to the empty string.
    // 3. Otherwise, remove this's async content attribute.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe {
        if value {
            dom_bindings::set_reflected_attribute(this.cell(), async_attribute(), Utf16String::default());
        } else {
            dom_bindings::remove_attribute(this.cell(), &async_name());
        }
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-text
pub(crate) fn text(this: &DomNode, _: &mut CallContext) -> WebIdlResult<TrustedScriptOrDOMString> {
    // The text attribute's getter must return this script element's child text content.
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(TrustedScriptOrDOMString::DOMString(unsafe {
        dom_bindings::child_text_content(this.cell())
    }))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-text-idl-attribute
pub(crate) fn set_text(this: &DomNode, cx: &mut CallContext, value: TrustedScriptOrDOMString) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this’s relevant
    //    global object, the given value, HTMLScriptElement text, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement text",
    )?;

    // 2. Set this’s script text value to the given value.
    // 3. String replace all with the given value within this.
    set_script_text(this, ScriptTextSetter::Text, &value);
    Ok(())
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-src-idl-attribute
pub(crate) fn src(this: &DomNode, _: &mut CallContext) -> WebIdlResult<TrustedScriptURLOrUSVString> {
    // 1. Let element be the result of running this's get the element.
    // 2. Let contentAttributeValue be the result of running this's get the content attribute.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    let content_attribute_value = unsafe { dom_bindings::get_attribute(this.cell(), &Utf16String::from_ascii(b"src")) };

    // 3. If contentAttributeValue is null, then return the empty string.
    // 4. Let urlString be the result of encoding-parsing-and-serializing a URL given contentAttributeValue, relative to
    //    element's node document.
    let url_string = content_attribute_value.and_then(|value| {
        // SAFETY: The node is live, and the string is lent for the call.
        let url_string = unsafe {
            web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(
                core::ptr::from_ref(this.cell()).cast_mut().cast(),
                value.raw_identity(),
            )
        };
        // SAFETY: A raw word other than zero is that of a string whose reference passes to the caller.
        (url_string != 0).then(|| unsafe { Utf16String::from_raw_owned(url_string) })
    });

    // 5. If urlString is not failure, then return urlString.
    // 6. Return contentAttributeValue, converted to a scalar value string.
    // FIXME: This returns the empty string rather than contentAttributeValue where urlString is failure.
    Ok(TrustedScriptURLOrUSVString::USVString(UsvString::from_ascii_string(
        url_string.unwrap_or_default(),
    )))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-src-idl-attribute
pub(crate) fn set_src(this: &DomNode, cx: &mut CallContext, value: TrustedScriptURLOrUSVString) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScriptURL, this’s relevant
    //    global object, the given value, HTMLScriptElement src, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScriptURL,
        value.into(),
        "HTMLScriptElement src",
    )?;

    // 2. Set this’s src content attribute to value.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_reflected_attribute(this.cell(), src_attribute(), value) };
    Ok(())
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-textContent-idl-attribute
pub(crate) fn text_content(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<TrustedScriptOrDOMString>> {
    // 1. Return the result of running get text content with this.
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_content(this.cell()) }.map(TrustedScriptOrDOMString::DOMString))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-textContent-idl-attribute
pub(crate) fn set_text_content(
    this: &DomNode,
    cx: &mut CallContext,
    value: Option<TrustedScriptOrDOMString>,
) -> WebIdlResult<()> {
    // NB: The textContent setter of Node acts as if a null value were the empty string,
    //     https://dom.spec.whatwg.org/#dom-node-textcontent, which this one does too.
    let value = value.unwrap_or_else(|| TrustedScriptOrDOMString::DOMString(Utf16String::default()));

    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this's relevant
    //    global object, the given value, HTMLScriptElement textContent, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement textContent",
    )?;

    // 2. Set this’s script text value to value.
    // 3. Run set text content with this and value.
    set_script_text(this, ScriptTextSetter::TextContent, &value);
    Ok(())
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-innerText-idl-attribute
pub(crate) fn inner_text(this: &DomNode, _: &mut CallContext) -> WebIdlResult<TrustedScriptOrDOMString> {
    // 1. Return the result of running get text content with this.
    // NB: As for HTMLElement, these are the get the text steps.
    Ok(TrustedScriptOrDOMString::DOMString(get_the_text(this)?))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-innerText-idl-attribute
pub(crate) fn set_inner_text(
    this: &DomNode,
    cx: &mut CallContext,
    value: TrustedScriptOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let value be the result of calling Get Trusted Type compliant string with TrustedScript, this’s relevant
    //    global object, the given value, HTMLScriptElement innerText, and script.
    let value = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedScript,
        value.into(),
        "HTMLScriptElement innerText",
    )?;

    // 2. Set this’s script text value to value.
    // 3. Run set the inner text steps with this and value.
    set_script_text(this, ScriptTextSetter::InnerText, &value);
    Ok(())
}
