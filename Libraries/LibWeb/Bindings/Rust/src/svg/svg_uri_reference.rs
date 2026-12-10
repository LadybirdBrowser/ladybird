/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the SVGURIReference mixin, https://svgwg.org/svg2-draft/types.html#InterfaceSVGURIReference

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_string::SVGAnimatedString;

/// Whether an element is defined to support the deprecated ‘xlink:href’ attribute.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SupportsXLinkHref {
    No,
    Yes,
}

/// The href IDL attribute of `this`, whose element supports the deprecated ‘xlink:href’ attribute where
/// `supports_xlink_href` says so.
/// https://svgwg.org/svg2-draft/types.html#__svg__SVGURIReference__href
pub(crate) fn href_of(this: &DomNode, supports_xlink_href: SupportsXLinkHref) -> WebIdlResult<Ref<SVGAnimatedString>> {
    // The href IDL attribute represents the value of the ‘href’ attribute, and, on elements that are defined to support
    // it, the deprecated ‘xlink:href’ attribute. On getting href, an SVGAnimatedString object is returned that:
    //    - reflects the ‘href’ attribute, and
    //    - if the element is defined to support the deprecated ‘xlink:href’ attribute, additionally reflects that
    //      deprecated attribute.
    Ok(SVGAnimatedString::reflect(
        this,
        "href",
        supports_xlink_href == SupportsXLinkHref::Yes,
    ))
}

/// The href IDL attribute of an element that supports the deprecated ‘xlink:href’ attribute.
/// https://svgwg.org/svg2-draft/types.html#__svg__SVGURIReference__href
pub(crate) fn href(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    href_of(this, SupportsXLinkHref::Yes)
}
