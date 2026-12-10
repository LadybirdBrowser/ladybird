/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTitleElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/semantics.html#htmltitleelement

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn text(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is a live title element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::title_element_text(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn set_text(this: &DomNode, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The node is a live title element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_title_element_text(this.cell(), &value) };
    Ok(())
}
