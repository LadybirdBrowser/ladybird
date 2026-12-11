/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Range that are implemented in Rust, https://dom.spec.whatwg.org/#interface-range

use ak::Utf16String;
use libjs_rust::api::MarkedVec;
use libweb_rust::dom::bindings::{
    self as dom_bindings, BoundaryPointBesideNode, HookException, RangeCell, RangeContentsMethod, RangeException,
    SetBoundaryPoints,
};
use libweb_rust::dom::cssom_view::ClientRect;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, current_global_object_associated_document, hook_exception};
use crate::bindings::dom_range::{DomRange, check_range_exception, range_outcome_exception};
use crate::bindings::interface::{ConstructedCppCell, Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::dom_rect_list::DOMRectList;
use crate::html::html_insertion::{get_trusted_type_compliant_input_for_legacy_sink, trusted_options_for_cpp};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;

/// The node that the cell is, which the DOM keeps alive for as long as it keeps `this` alive.
#[inline(always)]
fn node_of(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

unsafe extern "C" {
    fn web_dom_range_create(
        start_container: *const NodeCell,
        start_offset: u32,
        end_container: *const NodeCell,
        end_offset: u32,
    ) -> *mut RangeCell;
    fn web_dom_range_create_contextual_fragment(
        exception: *mut HookException,
        node: *const NodeCell,
        string: usize,
        trusted_options: *mut core::ffi::c_void,
        result: *mut *const NodeCell,
    ) -> bool;
}

/// https://dom.spec.whatwg.org/#dom-range-clonerange
pub(crate) fn clone_range(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<DomRange> {
    // The cloneRange() method steps are to return a new Range object with the same start and end as this.
    let range = this.cell();
    // SAFETY: The range is live and keeps its boundary points alive, which LibWeb makes a new live Range with, and the
    //         bindings run on the main thread.
    unsafe {
        let new_range = web_dom_range_create(
            dom_bindings::range_start_container(range),
            dom_bindings::range_start_offset(range),
            dom_bindings::range_end_container(range),
            dom_bindings::range_end_offset(range),
        );
        Ok(DomRange::from_cell(&*new_range))
    }
}

/// https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
#[inline(always)]
pub(crate) fn common_ancestor_container(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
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
pub(crate) fn set_start(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode, offset: u32) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SetStart(offset), offset)
}

/// https://dom.spec.whatwg.org/#dom-range-setend
#[inline(always)]
pub(crate) fn set_end(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode, offset: u32) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SetEnd(offset), offset)
}

/// https://dom.spec.whatwg.org/#dom-range-setstartbefore
#[inline(always)]
pub(crate) fn set_start_before(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartBefore),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setstartafter
#[inline(always)]
pub(crate) fn set_start_after(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartAfter),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setendbefore
#[inline(always)]
pub(crate) fn set_end_before(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndBefore),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-setendafter
#[inline(always)]
pub(crate) fn set_end_after(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(
        this,
        node,
        SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndAfter),
        0,
    )
}

/// https://dom.spec.whatwg.org/#dom-range-collapse
#[inline(always)]
pub(crate) fn collapse(this: &DomRange, _: &BrandedCallContext<'_>, to_start: bool) -> WebIdlResult<()> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    unsafe { dom_bindings::range_collapse(this.cell(), to_start) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-selectnode
#[inline(always)]
pub(crate) fn select_node(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SelectNode, 0)
}

/// https://dom.spec.whatwg.org/#dom-range-selectnodecontents
#[inline(always)]
pub(crate) fn select_node_contents(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    set_boundary_points(this, node, SetBoundaryPoints::SelectNodeContents, 0)
}

/// https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
#[inline(always)]
pub(crate) fn compare_boundary_points(
    this: &DomRange,
    _: &BrandedCallContext<'_>,
    how: u16,
    source_range: DomRange,
) -> WebIdlResult<i16> {
    // SAFETY: The ranges are live, and the bindings run on the main thread.
    let comparison = unsafe { dom_bindings::range_compare_boundary_points(this.cell(), how, source_range.cell()) };
    check_range_exception(comparison.exception, u32::from(how))?;
    Ok(comparison.value)
}

/// Runs `method`, a range method that changes the tree, on `this` with `node` as its argument, and answers the
/// fragment that it returns, if it returns one.
#[inline(always)]
fn change_contents(
    this: &DomRange,
    cx: &BrandedCallContext<'_>,
    method: RangeContentsMethod,
    node: Option<DomNode>,
) -> WebIdlResult<Option<DomNode>> {
    let mut exception = HookException::new();
    // SAFETY: The range and node are live, the slot holds no exception, and the bindings run on the main thread.
    let changed = unsafe {
        dom_bindings::range_change_contents(this.cell(), method, node.as_ref().map(DomNode::cell), &mut exception)
    };
    match changed {
        Ok(fragment) => Ok(fragment.map(node_of)),
        Err(outcome) if outcome.exception == RangeException::CloneThrew => Err(hook_exception(cx.vm(), &mut exception)),
        Err(outcome) => Err(range_outcome_exception(outcome)),
    }
}

/// https://dom.spec.whatwg.org/#dom-range-deletecontents
#[inline(always)]
pub(crate) fn delete_contents(this: &DomRange, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    change_contents(this, cx, RangeContentsMethod::DeleteContents, None)?;
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-extractcontents
#[inline(always)]
pub(crate) fn extract_contents(this: &DomRange, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    let fragment = change_contents(this, cx, RangeContentsMethod::ExtractContents, None)?;
    Ok(fragment.expect("extractContents() returns a fragment"))
}

/// https://dom.spec.whatwg.org/#dom-range-clonecontents
#[inline(always)]
pub(crate) fn clone_contents(this: &DomRange, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    let fragment = change_contents(this, cx, RangeContentsMethod::CloneContents, None)?;
    Ok(fragment.expect("cloneContents() returns a fragment"))
}

/// https://dom.spec.whatwg.org/#dom-range-insertnode
#[inline(always)]
pub(crate) fn insert_node(this: &DomRange, cx: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
    change_contents(this, cx, RangeContentsMethod::InsertNode, Some(node))?;
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-surroundcontents
#[inline(always)]
pub(crate) fn surround_contents(this: &DomRange, cx: &BrandedCallContext<'_>, new_parent: DomNode) -> WebIdlResult<()> {
    change_contents(this, cx, RangeContentsMethod::SurroundContents, Some(new_parent))?;
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-detach
#[inline(always)]
pub(crate) fn detach(_: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // The detach() method steps are to do nothing.
    // NOTE: Its functionality (disabling a Range object) was removed, but the method itself is preserved for
    //       compatibility.
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-range-ispointinrange
#[inline(always)]
pub(crate) fn is_point_in_range(
    this: &DomRange,
    _: &BrandedCallContext<'_>,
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
pub(crate) fn compare_point(
    this: &DomRange,
    _: &BrandedCallContext<'_>,
    node: DomNode,
    offset: u32,
) -> WebIdlResult<i16> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    let comparison = unsafe { dom_bindings::range_compare_point(this.cell(), node.cell(), offset) };
    check_range_exception(comparison.exception, offset)?;
    Ok(comparison.value)
}

/// https://dom.spec.whatwg.org/#dom-range-intersectsnode
#[inline(always)]
pub(crate) fn intersects_node(this: &DomRange, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<bool> {
    // SAFETY: The range and node are live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::range_intersects_node(this.cell(), node.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-range-stringifier
#[inline(always)]
pub(crate) fn to_string(this: &DomRange, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::range_stringify(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-range-range
pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<ConstructedCppCell> {
    // The new Range() constructor steps are to set this’s start and end to (current global object’s associated
    // Document, 0).
    let document = current_global_object_associated_document(cx);
    // SAFETY: The document is live, and LibWeb makes a new live Range with it.
    let range = unsafe { web_dom_range_create(document.cell(), 0, document.cell(), 0) };
    Ok(ConstructedCppCell(
        core::ptr::NonNull::new(range.cast()).expect("LibWeb creates the range"),
    ))
}

/// A DOMRect with the coordinates of `rect`, created in the realm of the call.
fn dom_rect(cx: &BrandedCallContext<'_>, rect: ClientRect) -> Ref<DOMRect> {
    allocate(cx.vm(), |_| DOMRect::new(rect.x, rect.y, rect.width, rect.height))
}

/// https://drafts.csswg.org/cssom-view/#dom-range-getclientrects
pub(crate) fn get_client_rects(this: &DomRange, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectList>> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    let rects = unsafe { libweb_rust::dom::cssom_view::range_get_client_rects(this.cell()) };
    // NB: Creating a rectangle can collect, so the rectangles created before it are kept in a MarkedVec until the list
    //     holds them.
    let created = MarkedVec::with_capacity(cx.vm(), rects.len());
    for rect in rects {
        created.push(dom_rect(cx, rect));
    }
    Ok(allocate(cx.vm(), |defer_gc| {
        DOMRectList::new(defer_gc, &created.values())
    }))
}

/// https://drafts.csswg.org/cssom-view/#dom-range-getboundingclientrect
pub(crate) fn get_bounding_client_rect(this: &DomRange, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
    // SAFETY: The range is live, and the bindings run on the main thread.
    let rect = unsafe { libweb_rust::dom::cssom_view::range_get_bounding_client_rect(this.cell()) };
    Ok(dom_rect(cx, rect))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
pub(crate) fn create_contextual_fragment(
    this: &DomRange,
    cx: &BrandedCallContext<'_>,
    string: TrustedHTMLOrDOMString,
) -> WebIdlResult<DomNode> {
    // 1. Let node be this's start node.
    // SAFETY: The range is live, and the bindings run on the main thread.
    let node = node_of(unsafe { dom_bindings::range_start_container(this.cell()) });

    // 2. Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input
    //    algorithm with this's relevant global object, string, a new SetHTMLUnsafeOptions dictionary whose runScripts
    //    member is set to true and whose other members are set to their default values, "Range
    //    createContextualFragment", node's node document's type, and false.
    // NOTE: A Trusted Types default policy can override the options, for example by setting runScripts to false to
    //       prevent scripts from executing when inserting the returned fragment.
    // NB: This uses node's relevant global object rather than this's, as LibWeb always has.
    let (compliant_string, trusted_options) = get_trusted_type_compliant_input_for_legacy_sink(
        cx.vm(),
        &node,
        string,
        "Range createContextualFragment",
        true,
    )?;

    // NB: C++ runs the remaining steps, which other C++ code also uses, see Range::create_contextual_fragment().
    let mut exception = HookException::new();
    let mut fragment = core::ptr::null();
    // SAFETY: The node and the options are live, the slot holds no exception, and the bindings run on the main thread.
    let completed_normally = unsafe {
        web_dom_range_create_contextual_fragment(
            &raw mut exception,
            node.cell(),
            compliant_string.raw_identity(),
            trusted_options_for_cpp(trusted_options.as_ref()),
            &raw mut fragment,
        )
    };
    if !completed_normally {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: C++ gives a live DocumentFragment node.
    Ok(node_of(unsafe { &*fragment }))
}
