/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Text that are implemented in Rust, https://dom.spec.whatwg.org/#interface-text

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use libweb_rust::dom::bindings::SplitTextError;

pub(crate) use super::document_or_shadow_root::assigned_slot;
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, current_global_object_associated_document};
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-text-text
pub(crate) fn construct(cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    // The new Text(data) constructor steps are to set this's data to data and this's node document to current
    // global object's associated Document.
    let document = current_global_object_associated_document(cx);
    let node = dom_bindings::create_text_node(cx, document.cell(), data);
    Ok(DomNode::from(node))
}

/// https://dom.spec.whatwg.org/#dom-text-splittext
#[inline(always)]
pub(crate) fn split_text(this: &DomNode, cx: &BrandedCallContext<'_>, offset: u32) -> WebIdlResult<DomNode> {
    // The splitText(offset) method steps are to split this with offset offset.
    match dom_bindings::split_text(cx, this.cell(), offset as usize) {
        Ok(new_node) => Ok(DomNode::from(new_node)),
        Err(SplitTextError::OffsetIsGreaterThanLength) => {
            Err(Exception::dom("IndexSizeError", "Split offset is greater than length"))
        }
        Err(SplitTextError::ReplacementOffsetOutOfRange) => {
            Err(Exception::dom("IndexSizeError", "Replacement offset out of range."))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
pub(crate) fn whole_text(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::whole_text(cx, this.cell()))
}
