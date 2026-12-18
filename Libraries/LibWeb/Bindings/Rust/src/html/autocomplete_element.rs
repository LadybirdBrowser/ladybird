/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The autocomplete IDL attribute of the input, select and textarea elements,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedAttribute};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// The autocomplete content attribute.
const AUTOCOMPLETE_ATTRIBUTE: ReflectedAttribute = ReflectedAttribute::new("autocomplete");

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
pub(crate) fn autocomplete(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::autocomplete(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
pub(crate) fn set_autocomplete(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // The autocomplete IDL attribute [...] on setting, must reflect the content attribute of the same name.
    dom_bindings::set_reflected_attribute(cx, this.cell(), AUTOCOMPLETE_ATTRIBUTE, value);
    Ok(())
}
