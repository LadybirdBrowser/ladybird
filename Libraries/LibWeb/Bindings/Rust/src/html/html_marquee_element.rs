/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMarqueeElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/obsolete.html#htmlmarqueeelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub(crate) fn r#loop(this: &DomNode, _: &CallContext) -> WebIdlResult<i32> {
    // SAFETY: The node is a live marquee element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::marquee_loop(this.cell()) })
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub(crate) fn set_loop(this: &DomNode, _: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    // SAFETY: The node is a live marquee element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_marquee_loop(this.cell(), value) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-start
pub(crate) fn start(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live marquee element, and the bindings run on the main thread.
    unsafe { dom_bindings::turn_marquee_on_or_off(this.cell(), true) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-stop
pub(crate) fn stop(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The node is a live marquee element, and the bindings run on the main thread.
    unsafe { dom_bindings::turn_marquee_on_or_off(this.cell(), false) };
    Ok(())
}
