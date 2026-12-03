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
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::{CallContext, WebIdlResult};

/// https://dom.spec.whatwg.org/#dom-text-splittext
#[inline(always)]
pub(crate) fn split_text(this: &DomNode, _: &mut CallContext, offset: u32) -> WebIdlResult<DomNode> {
    // The splitText(offset) method steps are to split this with offset offset.
    // SAFETY: The node is a live Text node, and the bindings run on the main thread.
    match unsafe { dom_bindings::split_text(this.cell(), offset as usize) } {
        // SAFETY: The new node is live, and is held on the stack from here on.
        Ok(new_node) => Ok(unsafe { DomNode::from_cell(new_node) }),
        Err(SplitTextError::OffsetIsGreaterThanLength) => {
            Err(dom_exception("IndexSizeError", "Split offset is greater than length"))
        }
        Err(SplitTextError::ReplacementOffsetOutOfRange) => {
            Err(dom_exception("IndexSizeError", "Replacement offset out of range."))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
pub(crate) fn whole_text(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live Text node, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::whole_text(this.cell()) })
}
