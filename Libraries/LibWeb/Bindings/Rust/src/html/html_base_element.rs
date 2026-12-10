/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLBaseElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/semantics.html#htmlbaseelement

use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
pub(crate) fn href(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    // SAFETY: The node is a live base element, and the bindings run on the main thread.
    let href = unsafe { dom_bindings::base_element_href(this.cell()) };
    Ok(UsvString::from_utf16_string(&href))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
pub(crate) fn set_href(this: &DomNode, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    // The href IDL attribute, on setting, must set the href content attribute to the given new value.
    let href = ReflectedAttribute::short("href").expect("href is a short string");
    // SAFETY: The node is a live base element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_reflected_attribute(this.cell(), href, value.into()) };
    Ok(())
}
