/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members that the iframe, frame, object and embed elements share as navigable containers,
//! https://html.spec.whatwg.org/multipage/document-sequences.html#navigable-container

use libweb_rust::html::navigable_container;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{CppInterface, window_proxy_object};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentdocument
pub(crate) fn content_document(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The element is a navigable container, and nothing calls into C++ before the document is held.
    let document = unsafe { navigable_container::content_document(cx, this.cell()) };
    // SAFETY: The document is live.
    Ok(document.map(|document| unsafe { DomNode::from_cell(document) }))
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentwindow
pub(crate) fn content_window(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    // NB: The bindings convert the WindowProxy to its object in the wrapper world of the realm of the call.
    // SAFETY: The content navigable keeps its WindowProxy alive.
    Ok(unsafe { window_proxy_object(navigable_container::content_window(cx, this.cell())) })
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
pub(crate) fn get_svg_document(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The element is a navigable container, and nothing calls into C++ before the document is held.
    let document = unsafe { navigable_container::get_svg_document(cx, this.cell()) };
    // SAFETY: The document is live.
    Ok(document.map(|document| unsafe { DomNode::from_cell(document) }))
}
