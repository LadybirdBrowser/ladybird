/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLProgressElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlprogresselement

use libjs_rust::api::number_to_ascii_utf16_string;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::ProgressMember;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-value
pub(crate) fn value(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    // SAFETY: The node is a live progress element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::progress_member(this.cell(), ProgressMember::Value) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-value
pub(crate) fn set_value(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    // SAFETY: The node is a live progress element, and the bindings run on the main thread.
    unsafe {
        dom_bindings::set_progress_member(this.cell(), ProgressMember::Value, value, number_to_ascii_utf16_string);
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-max
pub(crate) fn max(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    // SAFETY: The node is a live progress element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::progress_member(this.cell(), ProgressMember::Max) })
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-max
pub(crate) fn set_max(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    // SAFETY: The node is a live progress element, and the bindings run on the main thread.
    unsafe { dom_bindings::set_progress_member(this.cell(), ProgressMember::Max, value, number_to_ascii_utf16_string) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-position
pub(crate) fn position(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    // SAFETY: The node is a live progress element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::progress_member(this.cell(), ProgressMember::Position) })
}
