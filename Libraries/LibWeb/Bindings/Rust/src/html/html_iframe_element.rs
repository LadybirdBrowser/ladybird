/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLIFrameElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/iframe-embed-object.html#htmliframeelement

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute, TokenListAttribute};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_type_policy::{TrustedTypeName, get_trusted_type_compliant_string_for_script};

pub(crate) use crate::html::navigable_container::{content_document, content_window, get_svg_document};

fn srcdoc_attribute() -> ReflectedAttribute {
    ReflectedAttribute::short("srcdoc").expect("srcdoc is a short string")
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-srcdoc
pub(crate) fn srcdoc(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<TrustedHTMLOrDOMString> {
    // 1. Let attribute be the result of running get an attribute by namespace and local name given null, srcdoc's
    //    local name, and this.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    let attribute = unsafe { dom_bindings::get_attribute_ns(this.cell(), None, &Utf16String::from_ascii(b"srcdoc")) };

    // 2. If attribute is null, then return the empty string.
    // 3. Return attribute's value.
    Ok(TrustedHTMLOrDOMString::DOMString(attribute.unwrap_or_default()))
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-srcdoc
pub(crate) fn set_srcdoc(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: TrustedHTMLOrDOMString,
) -> WebIdlResult<()> {
    // 1. Let compliantString be the result of invoking the Get Trusted Type compliant string algorithm with
    //    TrustedHTML, this's relevant global object, the given value, "HTMLIFrameElement srcdoc", and "script".
    let compliant_string = get_trusted_type_compliant_string_for_script(
        this,
        cx,
        TrustedTypeName::TrustedHTML,
        value.into(),
        "HTMLIFrameElement srcdoc",
    )?;

    // 2. Set an attribute value given this, srcdoc's local name, and compliantString.
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_reflected_attribute(this.cell(), srcdoc_attribute(), compliant_string) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-sandbox
pub(crate) fn sandbox(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, TokenListAttribute::Sandbox)
}
