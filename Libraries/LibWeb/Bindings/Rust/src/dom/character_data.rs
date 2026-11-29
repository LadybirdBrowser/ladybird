/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of CharacterData that are implemented in Rust, https://dom.spec.whatwg.org/#interface-characterdata

use libweb_rust::dom::bindings as dom_bindings;

pub(crate) use super::node::{next_element_sibling, previous_element_sibling};
use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// https://dom.spec.whatwg.org/#dom-characterdata-length
#[inline(always)]
pub(crate) fn length_in_utf16_code_units(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    // SAFETY: The node is a live CharacterData node, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::character_data_length(this.cell()) })
}
