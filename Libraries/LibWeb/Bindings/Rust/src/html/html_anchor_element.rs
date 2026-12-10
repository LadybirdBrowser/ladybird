/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLAnchorElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/text-level-semantics.html#htmlanchorelement

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::interface::cell_from_abi;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::DOMTokenList;

pub(crate) use super::hyperlink_element_utils::{
    hash, host, hostname, origin, password, pathname, port, protocol, search, set_hash, set_host, set_hostname,
    set_password, set_pathname, set_port, set_protocol, set_search, set_username, username,
};
pub(crate) use super::hyperlink_element_utils::{href, set_href};

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-rellist
pub(crate) fn rel_list(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    // SAFETY: The node is a live a element, and the bindings run on the main thread.
    let list = unsafe { dom_bindings::hyperlink_element_rel_list(this.cell()) };
    // SAFETY: The element keeps the DOMTokenList, a cell of an interface implemented in Rust, alive.
    Ok(unsafe { cell_from_abi(list.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
pub(crate) fn text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live a element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::anchor_element_text(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
pub(crate) fn set_text(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live a element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_anchor_element_text(this.cell(), &value) };
    Ok(())
}
