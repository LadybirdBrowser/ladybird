/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Range that are implemented in Rust, https://dom.spec.whatwg.org/#interface-range

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::dom_node::DomNode;
use crate::bindings::dom_range::{DomRange, check_range_exception};
use crate::bindings::{CallContext, WebIdlResult};

/// The node that the cell is, which the DOM keeps alive for as long as it keeps `this` alive.
#[inline(always)]
fn node_of(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

/// https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
#[inline(always)]
pub(crate) fn common_ancestor_container(this: &DomRange, _: &mut CallContext) -> WebIdlResult<DomNode> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    Ok(node_of(unsafe {
        dom_bindings::range_common_ancestor_container(this.cell())
    }))
}

/// https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
#[inline(always)]
pub(crate) fn compare_boundary_points(
    this: &DomRange,
    _: &mut CallContext,
    how: u16,
    source_range: DomRange,
) -> WebIdlResult<i16> {
    // SAFETY: The ranges are live, and the bindings run on the main thread.
    let comparison = unsafe { dom_bindings::range_compare_boundary_points(this.cell(), how, source_range.cell()) };
    check_range_exception(comparison.exception, u32::from(how))?;
    Ok(comparison.value)
}

/// https://dom.spec.whatwg.org/#dom-range-detach
#[inline(always)]
pub(crate) fn detach(_: &DomRange, _: &mut CallContext) -> WebIdlResult<()> {
    // The detach() method steps are to do nothing.
    // NOTE: Its functionality (disabling a Range object) was removed, but the method itself is preserved for
    //       compatibility.
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-ispointinrange
#[inline(always)]
pub(crate) fn is_point_in_range(
    this: &DomRange,
    _: &mut CallContext,
    node: DomNode,
    offset: u32,
) -> WebIdlResult<bool> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    let comparison = unsafe { dom_bindings::range_is_point_in_range(this.cell(), node.cell(), offset) };
    check_range_exception(comparison.exception, offset)?;
    Ok(comparison.value != 0)
}

/// https://dom.spec.whatwg.org/#dom-range-comparepoint
#[inline(always)]
pub(crate) fn compare_point(this: &DomRange, _: &mut CallContext, node: DomNode, offset: u32) -> WebIdlResult<i16> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    let comparison = unsafe { dom_bindings::range_compare_point(this.cell(), node.cell(), offset) };
    check_range_exception(comparison.exception, offset)?;
    Ok(comparison.value)
}

/// https://dom.spec.whatwg.org/#dom-range-intersectsnode
#[inline(always)]
pub(crate) fn intersects_node(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<bool> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::range_intersects_node(this.cell(), node.cell()) })
}
