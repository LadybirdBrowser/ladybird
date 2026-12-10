/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of AbstractRange that are implemented in Rust, https://dom.spec.whatwg.org/#interface-abstractrange

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::dom_range::DomRange;
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-range-startcontainer
#[inline(always)]
pub(crate) fn start_container(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    let node = unsafe { dom_bindings::range_start_container(this.cell()) };
    // SAFETY: A range keeps its start node alive.
    Ok(unsafe { DomNode::from_cell(node) })
}

/// https://dom.spec.whatwg.org/#dom-range-startoffset
#[inline(always)]
pub(crate) fn start_offset(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The range is live.
    Ok(unsafe { dom_bindings::range_start_offset(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-range-endcontainer
#[inline(always)]
pub(crate) fn end_container(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    let node = unsafe { dom_bindings::range_end_container(this.cell()) };
    // SAFETY: A range keeps its end node alive.
    Ok(unsafe { DomNode::from_cell(node) })
}

/// https://dom.spec.whatwg.org/#dom-range-endoffset
#[inline(always)]
pub(crate) fn end_offset(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // SAFETY: The range is live.
    Ok(unsafe { dom_bindings::range_end_offset(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-range-collapsed
#[inline(always)]
pub(crate) fn collapsed(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The range is live.
    Ok(unsafe { dom_bindings::range_collapsed(this.cell()) })
}
