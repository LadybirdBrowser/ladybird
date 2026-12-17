/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLFieldSetElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlfieldsetelement

use ak::Utf16String;
use libweb_rust::dom::bindings::CollectionFilter;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;

pub(crate) use super::form_associated_element::{
    check_validity, form, report_validity, set_custom_validity, validation_message, validity, will_validate,
};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-fieldset-type
pub(crate) fn r#type(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The type IDL attribute must return the string "fieldset".
    Ok(Utf16String::from_ascii(b"fieldset"))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-fieldset-elements
pub(crate) fn elements(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The elements IDL attribute must return an HTMLCollection rooted at the fieldset element, whose filter matches
    // listed elements.
    Ok(kept_collection(this, cx, CollectionFilter::ListedElements))
}
