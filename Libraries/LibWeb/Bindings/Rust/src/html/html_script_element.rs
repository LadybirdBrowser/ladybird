/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLScriptElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/scripting.html#htmlscriptelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute, TokenListAttribute};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::strings::units_equal_ascii;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::services::web_bindings_encoding_parse_and_serialize_url_relative_to_node_document;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::html::html_element::get_the_text;
use crate::trusted_types::trusted_script::TrustedScriptOrDOMString;
use crate::trusted_types::trusted_script_url::TrustedScriptURLOrUSVString;
use crate::trusted_types::trusted_type_policy::{TrustedTypeName, get_trusted_type_compliant_string_for_script};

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

/// Sets the script text of this to `value`, the steps that follow getting the Trusted Type compliant string in the
/// setter, which C++ runs.
fn set_script_text(this: &DomNode, setter: ScriptTextSetter, value: &Utf16String) {
    // SAFETY: The node is a live HTML script element, the string is lent for the call, and the bindings run on the
    //         main thread.
    unsafe { web_html_script_element_set_script_text(this.cell(), setter, value.raw_identity()) };
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-async
pub(crate) fn r#async(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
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
pub(crate) fn set_async(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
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
pub(crate) fn text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptOrDOMString> {
    // The text attribute's getter must return this script element's child text content.
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(TrustedScriptOrDOMString::DOMString(unsafe {
        dom_bindings::child_text_content(this.cell())
    }))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-text-idl-attribute
pub(crate) fn set_text(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedScriptOrDOMString,
) -> WebIdlResult<()> {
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
pub(crate) fn src(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptURLOrUSVString> {
    // 1. Let element be the result of running this's get the element.
    // 2. Let contentAttributeValue be the result of running this's get the content attribute.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    let content_attribute_value =
        unsafe { libweb_rust::dom::attributes::element_get_attribute(this.cell(), &Utf16String::from_ascii(b"src")) };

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
pub(crate) fn set_src(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedScriptURLOrUSVString,
) -> WebIdlResult<()> {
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
pub(crate) fn text_content(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<TrustedScriptOrDOMString>> {
    // 1. Return the result of running get text content with this.
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_content(this.cell()) }.map(TrustedScriptOrDOMString::DOMString))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-textContent-idl-attribute
pub(crate) fn set_text_content(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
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
pub(crate) fn inner_text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<TrustedScriptOrDOMString> {
    // 1. Return the result of running get text content with this.
    // NB: As for HTMLElement, these are the get the text steps.
    Ok(TrustedScriptOrDOMString::DOMString(get_the_text(this)?))
}

/// https://w3c.github.io/trusted-types/dist/spec/#the-innerText-idl-attribute
pub(crate) fn set_inner_text(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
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

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-blocking
pub(crate) fn blocking(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, TokenListAttribute::Blocking)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-script-supports
pub(crate) fn supports(_: &BrandedCallContext<'_>, r#type: Utf16String) -> WebIdlResult<bool> {
    let r#type = r#type.as_units();
    // 1. If type is "classic", then return true.
    // 2. If type is "module", then return true.
    // 3. If type is "importmap", then return true.
    // FIXME: 4. If type is "speculationrules", then return true.
    // 5. Return false.
    Ok(["classic", "module", "importmap"]
        .iter()
        .any(|supported| units_equal_ascii(r#type, supported)))
}
