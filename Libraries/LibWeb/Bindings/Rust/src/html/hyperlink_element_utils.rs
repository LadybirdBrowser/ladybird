/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HyperlinkElementUtils and HTMLHyperlinkElementUtils that are implemented in Rust, which the
//! interfaces of the elements that include them share,
//! https://html.spec.whatwg.org/multipage/links.html#api-for-a-and-area-elements

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::HyperlinkMember;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
pub(crate) fn href(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Href))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-href
pub(crate) fn set_href(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Href, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-origin
pub(crate) fn origin(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Origin))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-protocol
pub(crate) fn protocol(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(
        cx,
        this.cell(),
        HyperlinkMember::Protocol,
    ))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-protocol
pub(crate) fn set_protocol(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Protocol, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-username
pub(crate) fn username(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(
        cx,
        this.cell(),
        HyperlinkMember::Username,
    ))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-username
pub(crate) fn set_username(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Username, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-password
pub(crate) fn password(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(
        cx,
        this.cell(),
        HyperlinkMember::Password,
    ))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-password
pub(crate) fn set_password(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Password, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-host
pub(crate) fn host(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Host))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-host
pub(crate) fn set_host(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Host, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hostname
pub(crate) fn hostname(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(
        cx,
        this.cell(),
        HyperlinkMember::Hostname,
    ))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hostname
pub(crate) fn set_hostname(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Hostname, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-port
pub(crate) fn port(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Port))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-port
pub(crate) fn set_port(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Port, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-pathname
pub(crate) fn pathname(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(
        cx,
        this.cell(),
        HyperlinkMember::Pathname,
    ))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-pathname
pub(crate) fn set_pathname(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Pathname, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-search
pub(crate) fn search(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Search))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-search
pub(crate) fn set_search(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Search, value.into_utf16_string());
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hash
pub(crate) fn hash(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::hyperlink_member(cx, this.cell(), HyperlinkMember::Hash))
}

/// https://html.spec.whatwg.org/multipage/links.html#dom-hyperlink-hash
pub(crate) fn set_hash(this: &DomNode, cx: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
    dom_bindings::set_hyperlink_member(cx, this.cell(), HyperlinkMember::Hash, value.into_utf16_string());
    Ok(())
}
