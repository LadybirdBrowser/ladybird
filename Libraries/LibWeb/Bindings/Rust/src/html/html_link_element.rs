/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLLinkElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/semantics.html#htmllinkelement

use libweb_rust::dom::bindings::TokenListAttribute;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-rellist
pub(crate) fn rel_list(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Rel)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-sizes
pub(crate) fn sizes(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Sizes)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-link-blocking
pub(crate) fn blocking(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Blocking)
}

pub(crate) use crate::css::link_style::sheet;
