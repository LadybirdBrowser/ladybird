/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLStyleElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/semantics.html#htmlstyleelement

use libweb_rust::dom::bindings::TokenListAttribute;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-style-blocking
pub(crate) fn blocking(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    reflected_token_list(this, cx, TokenListAttribute::Blocking)
}

pub(crate) use crate::css::link_style::{disabled, set_disabled, sheet};
