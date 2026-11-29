/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Range that are implemented in Rust, https://dom.spec.whatwg.org/#interface-range

use libweb_rust::dom::bindings::{self as dom_bindings, BoundaryPointBesideNode, SetBoundaryPoints};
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

/// Runs `method` on `this` with `node`, given the argument that a DOMException it throws names.
#[inline(always)]
fn set_boundary_points(this: &DomRange, node: DomNode, method: SetBoundaryPoints, argument: u32) -> WebIdlResult<()> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    let exception = unsafe { dom_bindings::range_set_boundary_points(this.cell(), node.cell(), method) };
    check_range_exception(exception, argument)
}

/// https://dom.spec.whatwg.org/#dom-range-setstart
#[inline(always)]
pub(crate) fn set_start(this: &DomRange, _: &mut CallContext, node: DomNode, offset: u32) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SetStart(offset), offset)
}

/// https://dom.spec.whatwg.org/#dom-range-setend
#[inline(always)]
pub(crate) fn set_end(this: &DomRange, _: &mut CallContext, node: DomNode, offset: u32) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SetEnd(offset), offset)
}

/// https://dom.spec.whatwg.org/#dom-range-setstartbefore
#[inline(always)]
pub(crate) fn set_start_before(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartBefore),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setstartafter
#[inline(always)]
pub(crate) fn set_start_after(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartAfter),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setendbefore
#[inline(always)]
pub(crate) fn set_end_before(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndBefore),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setendafter
#[inline(always)]
pub(crate) fn set_end_after(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndAfter),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-collapse
#[inline(always)]
pub(crate) fn collapse(this: &DomRange, _: &mut CallContext, to_start: bool) -> WebIdlResult<()> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    unsafe { dom_bindings::range_collapse(this.cell(), to_start) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-selectnode
#[inline(always)]
pub(crate) fn select_node(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SelectNode, 0)
}

/// https://dom.spec.whatwg.org/#dom-range-selectnodecontents
#[inline(always)]
pub(crate) fn select_node_contents(this: &DomRange, _: &mut CallContext, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SelectNodeContents, 0)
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
