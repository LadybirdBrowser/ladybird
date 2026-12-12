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
pub(crate) fn target(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::processing_instruction_target(cx, this.cell()).into())
}
