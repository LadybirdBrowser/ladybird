/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DOMImplementation that are implemented in Rust, https://dom.spec.whatwg.org/#interface-domimplementation

use ak::Utf16String;
use libjs_rust::api::wrappable_of;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// The associated document of the DOMImplementation.
#[inline(always)]
fn associated_document(this: &CppInterface) -> &NodeCell {
    let implementation = wrappable_of(&this.wrapper()).expect("a wrapper of a DOMImplementation wraps one");
    // SAFETY: The wrapper keeps the DOMImplementation alive, which keeps its document alive.
    unsafe { dom_bindings::dom_implementation_document(implementation) }
}

/// https://dom.spec.whatwg.org/#dom-domimplementation-createdocumenttype
pub(crate) fn create_document_type(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    name: Utf16String,
    public_id: Utf16String,
    system_id: Utf16String,
) -> WebIdlResult<DomNode> {
    // SAFETY: The document is live, and the bindings run on the main thread.
    match unsafe { dom_bindings::create_document_type(associated_document(this), &name, public_id, system_id) } {
        Some(doctype) => Ok(node_of(doctype)),
        None => Err(dom_exception("InvalidCharacterError", "Invalid doctype name")),
    }
}

/// https://dom.spec.whatwg.org/#dom-domimplementation-hasfeature
pub(crate) fn has_feature(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // The hasFeature() method steps are to return true.
    Ok(true)
}
