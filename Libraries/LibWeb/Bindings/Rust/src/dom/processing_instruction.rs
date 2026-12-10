/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ProcessingInstruction that are implemented in Rust,
//! https://dom.spec.whatwg.org/#interface-processinginstruction

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-processinginstruction-target
pub(crate) fn target(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live processing instruction, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::processing_instruction_target(this.cell()) }.into())
}
