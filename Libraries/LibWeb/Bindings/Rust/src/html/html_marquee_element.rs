/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMarqueeElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/obsolete.html#htmlmarqueeelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub(crate) fn r#loop(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(dom_bindings::marquee_loop(cx, this.cell()))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub(crate) fn set_loop(this: &DomNode, cx: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    dom_bindings::set_marquee_loop(cx, this.cell(), value);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-start
pub(crate) fn start(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::turn_marquee_on_or_off(cx, this.cell(), true);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-stop
pub(crate) fn stop(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    dom_bindings::turn_marquee_on_or_off(cx, this.cell(), false);
    Ok(())
}
