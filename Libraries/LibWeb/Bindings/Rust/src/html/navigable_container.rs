/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members that the iframe, frame, object and embed elements share as navigable containers,
//! https://html.spec.whatwg.org/multipage/document-sequences.html#navigable-container
//!
//! C++ keeps the content navigable of a container, so the members run their steps there through
//! web_html_navigable_container_steps().

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Object};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// The steps that web_html_navigable_container_steps() runs.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NavigableContainerSteps {
    ContentDocument = 0,
    ContentWindow = 1,
    GetSVGDocument = 2,
}

unsafe extern "C" {
    fn web_html_navigable_container_steps(container: *mut c_void, steps: NavigableContainerSteps) -> *mut c_void;
}

fn steps(this: &DomNode, steps: NavigableContainerSteps) -> *mut c_void {
    // SAFETY: The node is a live navigable container.
    unsafe { web_html_navigable_container_steps(this.as_ptr(), steps) }
}

/// The document that C++ returns, or null.
fn document(document: *mut c_void) -> Option<DomNode> {
    // SAFETY: C++ returns a live document, which its navigable keeps alive, or null.
    NonNull::new(document.cast::<NodeCell>()).map(|document| unsafe { DomNode::from_cell(document.as_ref()) })
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentdocument
pub(crate) fn content_document(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(document(steps(this, NavigableContainerSteps::ContentDocument)))
}

/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#dom-iframe-contentwindow
pub(crate) fn content_window(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
    // NB: The bindings convert the WindowProxy to its object in the wrapper world of the realm of the call.
    let window_proxy = steps(this, NavigableContainerSteps::ContentWindow);
    // SAFETY: C++ returns the live object of the WindowProxy, or null.
    Ok(NonNull::new(window_proxy.cast::<Object>())
        .map(|object| unsafe { CppInterface::from_wrapper(Gc::from_non_null(object)) }))
}

/// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
pub(crate) fn get_svg_document(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(document(steps(this, NavigableContainerSteps::GetSVGDocument)))
}
