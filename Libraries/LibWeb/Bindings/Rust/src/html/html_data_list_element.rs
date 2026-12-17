/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLDataListElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmldatalistelement

use libweb_rust::dom::bindings::CollectionFilter;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::html_collection::HTMLCollection;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-datalist-options
pub(crate) fn options(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<HTMLCollection>> {
    // The options IDL attribute must return an HTMLCollection rooted at the datalist node, whose filter matches option
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::OptionElements))
}
