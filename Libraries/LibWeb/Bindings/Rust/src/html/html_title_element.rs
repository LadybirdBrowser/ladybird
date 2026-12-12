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
pub(crate) fn text(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::title_element_text(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
pub(crate) fn set_text(this: &DomNode, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    dom_bindings::set_title_element_text(cx, this.cell(), &value);
    Ok(())
}
