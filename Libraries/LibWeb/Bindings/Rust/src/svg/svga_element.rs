/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGAElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/linking.html#InterfaceSVGAElement

use libweb_rust::dom::bindings::TokenListAttribute;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::dom_token_list::{DOMTokenList, reflected_token_list};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::html::hyperlink_element_utils::{
    hash, host, hostname, origin, password, pathname, port, protocol, search, set_hash, set_host, set_hostname,
    set_password, set_pathname, set_port, set_protocol, set_search, set_username, username,
};
pub(crate) use crate::svg::svg_uri_reference::href;

/// https://svgwg.org/svg2-draft/linking.html#__svg__SVGAElement__relList
pub(crate) fn rel_list(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMTokenList>> {
    // The relList IDL attribute reflects the ‘rel’ content attribute.
    reflected_token_list(this, cx, TokenListAttribute::Rel)
}

/// https://svgwg.org/svg2-draft/linking.html#__svg__SVGAElement__target
pub(crate) fn target(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    // The target IDL attribute reflects the ‘target’ content attribute.
    Ok(SVGAnimatedString::reflect(this, "target", false))
}
