/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DocumentType that are implemented in Rust, https://dom.spec.whatwg.org/#interface-documenttype

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, DocumentTypeString};

pub(crate) use super::node::{after, before, remove, replace_with};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

fn document_type_string(this: &DomNode, string: DocumentTypeString) -> Utf16String {
    // SAFETY: The node is a live doctype, and the bindings run on the main thread.
    unsafe { dom_bindings::document_type_string(this.cell(), string) }
}

/// https://dom.spec.whatwg.org/#dom-documenttype-name
pub(crate) fn name(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, DocumentTypeString::Name))
}

/// https://dom.spec.whatwg.org/#dom-documenttype-publicid
pub(crate) fn public_id(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, DocumentTypeString::PublicId))
}

/// https://dom.spec.whatwg.org/#dom-documenttype-systemid
pub(crate) fn system_id(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, DocumentTypeString::SystemId))
}
