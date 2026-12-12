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

fn document_type_string(this: &DomNode, cx: &BrandedCallContext<'_>, string: DocumentTypeString) -> Utf16String {
    dom_bindings::document_type_string(cx, this.cell(), string)
}

/// https://dom.spec.whatwg.org/#dom-documenttype-name
pub(crate) fn name(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, cx, DocumentTypeString::Name))
}

/// https://dom.spec.whatwg.org/#dom-documenttype-publicid
pub(crate) fn public_id(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, cx, DocumentTypeString::PublicId))
}

/// https://dom.spec.whatwg.org/#dom-documenttype-systemid
pub(crate) fn system_id(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(document_type_string(this, cx, DocumentTypeString::SystemId))
}
