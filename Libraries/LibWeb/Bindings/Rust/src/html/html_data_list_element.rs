/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLDataListElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmldatalistelement

use libweb_rust::dom::bindings::CollectionFilter;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, kept_collection};
use crate::bindings::{CallContext, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-datalist-options
pub(crate) fn options(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<CppInterface> {
    // The options IDL attribute must return an HTMLCollection rooted at the datalist node, whose filter matches option
    // elements.
    Ok(kept_collection(this, cx, CollectionFilter::OptionElements))
}
