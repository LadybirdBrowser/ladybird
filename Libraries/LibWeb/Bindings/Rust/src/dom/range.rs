/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Range, https://dom.spec.whatwg.org/#interface-range

use core::ffi::c_void;
use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::{
    self as dom_bindings, BoundaryPointBesideNode, HookException, OnMainThread, OnMainThreadByContract, RangeCell,
    RangeContentsMethod, RangeException, RangeOutcome, SetBoundaryPoints,
};
use libweb_rust::dom::cssom_view::ClientRect;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::range::{LiveRangeCore, new_live_range_core, register_live_range};

use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::{
    DomNode, current_global_object_associated_document, hook_exception, validity_exception,
};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::abstract_range::{AbstractRange, cell_of_range};
use crate::dom::node::node_of;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::dom_rect_list::DOMRectList;
use crate::html::html_insertion::{
    FragmentFastPath, FragmentParserMode, InsertionOptions, create_body_element, fragment_parsing_algorithm_steps,
    get_trusted_type_compliant_input_for_legacy_sink,
};
use crate::trusted_types::trusted_html::TrustedHTMLOrDOMString;
use crate::trusted_types::trusted_html_parser_options::TrustedHTMLParserOptions;

#[inline(always)]
fn check_range_exception(exception: RangeException, argument: u32) -> WebIdlResult<()> {
    match exception {
        RangeException::None => Ok(()),
        _ => Err(range_exception(exception, argument)),
    }
}

/// The DOMException that libweb_rust's answer `exception` to a range method, which is not RangeException::None, says to
/// throw, given the argument that caused it.
#[cold]
#[inline(never)]
pub(crate) fn range_exception(exception: RangeException, argument: u32) -> Exception {
    let (name, message) = match exception {
        RangeException::None => unreachable!("no exception throws nothing"),
        RangeException::InvalidNodeTypeError => ("InvalidNodeTypeError", "Node cannot be a DocumentType.".to_owned()),
        RangeException::IndexSizeError => (
            "IndexSizeError",
            format!("Node does not contain a child at offset {argument}"),
        ),
        RangeException::NotSupportedError => (
            "NotSupportedError",
            format!(
                "Expected 'how' to be one of START_TO_START (0), START_TO_END (1), END_TO_END (2) or END_TO_START (3), \
                 got {argument}"
            ),
        ),
        RangeException::WrongDocumentError => (
            "WrongDocumentError",
            "Given node is not in the same tree as the range.".to_owned(),
        ),
        RangeException::NodeHasNoParent => ("InvalidNodeTypeError", "Given node has no parent.".to_owned()),
        RangeException::ContainedChildIsADoctype => {
            ("HierarchyRequestError", "Contained child is a DocumentType".to_owned())
        }
        RangeException::InappropriateStartNodeForInsertion => (
            "HierarchyRequestError",
            "Range has inappropriate start node for insertion".to_owned(),
        ),
        RangeException::NonTextNodeIsPartiallyContained => (
            "InvalidStateError",
            "Non-Text node is partially contained in range.".to_owned(),
        ),
        RangeException::InvalidNewParentType => ("InvalidNodeTypeError", "Invalid parent node type".to_owned()),
        RangeException::SubstringOffsetOutOfRange => ("IndexSizeError", "Substring offset out of range.".to_owned()),
        RangeException::ReplacementOffsetOutOfRange => {
            ("IndexSizeError", "Replacement offset out of range.".to_owned())
        }
        RangeException::SplitOffsetOutOfRange => ("IndexSizeError", "Split offset is greater than length".to_owned()),
        RangeException::PreInsertValidity => unreachable!("a range method that inserts answers a RangeOutcome"),
        RangeException::CloneThrew => unreachable!("the slot of the clone holds the exception"),
    };
    Exception::Dom(name, Utf16String::from_utf8(&message))
}

/// The DOMException that libweb_rust's answer `outcome` to a range method that changes the tree says to throw, which is
/// neither RangeException::None nor RangeException::CloneThrew.
#[cold]
#[inline(never)]
fn range_outcome_exception(outcome: RangeOutcome) -> Exception {
    match outcome.pre_insert_validity() {
        Some(validity) => validity_exception(validity),
        None => range_exception(outcome.exception, outcome.argument),
    }
}

/// A DOMRect with the coordinates of `rect`, created in the realm of the call.
fn dom_rect(cx: &BrandedCallContext<'_>, rect: ClientRect) -> Ref<DOMRect> {
    allocate(cx.vm(), |_| DOMRect::new(rect.x, rect.y, rect.width, rect.height))
}

// https://dom.spec.whatwg.org/#concept-live-range
#[derive(Trace)]
#[repr(transparent)]
pub(crate) struct Range {
    core: LiveRangeCore,
}

impl Wrappable for Range {}

impl Inherits<AbstractRange> for Range {
    const PARENT_IS_AT_START: bool = offset_of!(Self, core) == 0;

    #[inline(always)]
    fn parent(&self) -> &AbstractRange {
        AbstractRange::from_core(self.core.range())
    }
}

impl Range {
    pub(crate) fn create(vm: &Vm, cx: impl OnMainThread, start: (&NodeCell, u32), end: (&NodeCell, u32)) -> Ref<Self> {
        let range = allocate(vm, |_| Self {
            core: new_live_range_core(cx, start, end),
        });
        // SAFETY: The range is live, and holds the core.
        unsafe { register_live_range(range.as_non_null().cast(), &range.core) };
        range
    }

    // https://dom.spec.whatwg.org/#dom-range-range
    pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // The new Range() constructor steps are to set this’s start and end to (current global object’s associated
        // Document, 0).
        let document = current_global_object_associated_document(cx);
        Ok(Self::create(cx.vm(), cx, (document.cell(), 0), (document.cell(), 0)))
    }

    // https://dom.spec.whatwg.org/#dom-range-clonerange
    pub(crate) fn clone_range(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // The cloneRange() method steps are to return a new Range object with the same start and end as this.
        let range = self.core.range();
        // SAFETY: The range keeps its start and end nodes alive.
        let (start_container, end_container) = unsafe {
            (
                dom_bindings::range_start_container(cx, range),
                dom_bindings::range_end_container(cx, range),
            )
        };
        Ok(Self::create(
            cx.vm(),
            cx,
            (start_container, dom_bindings::range_start_offset(range)),
            (end_container, dom_bindings::range_end_offset(range)),
        ))
    }

    // https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
    #[inline(always)]
    pub(crate) fn common_ancestor_container(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        // SAFETY: The node is wrapped before anything calls into C++.
        Ok(node_of(unsafe {
            dom_bindings::range_common_ancestor_container(cx, cell_of_range(this))
        }))
    }

    /// Runs `method` on `this` with `node`, given the argument that a DOMException it throws names.
    #[inline(always)]
    fn set_boundary_points(
        this: &Ref<Self>,
        node: DomNode,
        method: SetBoundaryPoints,
        argument: u32,
    ) -> WebIdlResult<()> {
        // SAFETY: The range and node are live, and the bindings run on the main thread.
        let exception = unsafe {
            dom_bindings::range_set_boundary_points(
                OnMainThreadByContract::new(),
                cell_of_range(this),
                node.cell(),
                method,
            )
        };
        check_range_exception(exception, argument)
    }

    // https://dom.spec.whatwg.org/#dom-range-setstart
    #[inline(always)]
    pub(crate) fn set_start(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        node: DomNode,
        offset: u32,
    ) -> WebIdlResult<()> {
        Self::set_boundary_points(this, node, SetBoundaryPoints::SetStart(offset), offset)
    }

    // https://dom.spec.whatwg.org/#dom-range-setend
    #[inline(always)]
    pub(crate) fn set_end(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        node: DomNode,
        offset: u32,
    ) -> WebIdlResult<()> {
        Self::set_boundary_points(this, node, SetBoundaryPoints::SetEnd(offset), offset)
    }

    // https://dom.spec.whatwg.org/#dom-range-setstartbefore
    #[inline(always)]
    pub(crate) fn set_start_before(this: &Ref<Self>, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::set_boundary_points(
            this,
            node,
            SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartBefore),
            0,
        )
    }

    // https://dom.spec.whatwg.org/#dom-range-setstartafter
    #[inline(always)]
    pub(crate) fn set_start_after(this: &Ref<Self>, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::set_boundary_points(
            this,
            node,
            SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::StartAfter),
            0,
        )
    }

    // https://dom.spec.whatwg.org/#dom-range-setendbefore
    #[inline(always)]
    pub(crate) fn set_end_before(this: &Ref<Self>, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::set_boundary_points(
            this,
            node,
            SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndBefore),
            0,
        )
    }

    // https://dom.spec.whatwg.org/#dom-range-setendafter
    #[inline(always)]
    pub(crate) fn set_end_after(this: &Ref<Self>, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::set_boundary_points(
            this,
            node,
            SetBoundaryPoints::BesideNode(BoundaryPointBesideNode::EndAfter),
            0,
        )
    }

    // https://dom.spec.whatwg.org/#dom-range-collapse
    #[inline(always)]
    pub(crate) fn collapse(this: &Ref<Self>, cx: &BrandedCallContext<'_>, to_start: bool) -> WebIdlResult<()> {
        dom_bindings::range_collapse(cx, cell_of_range(this), to_start);
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-range-selectnode
    #[inline(always)]
    pub(crate) fn select_node(this: &Ref<Self>, _: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::set_boundary_points(this, node, SetBoundaryPoints::SelectNode, 0)
    }

    // https://dom.spec.whatwg.org/#dom-range-selectnodecontents
    #[inline(always)]
    pub(crate) fn select_node_contents(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        node: DomNode,
    ) -> WebIdlResult<()> {
        Self::set_boundary_points(this, node, SetBoundaryPoints::SelectNodeContents, 0)
    }

    // https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
    #[inline(always)]
    pub(crate) fn compare_boundary_points(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        how: u16,
        source_range: Ref<Self>,
    ) -> WebIdlResult<i16> {
        let comparison =
            dom_bindings::range_compare_boundary_points(cx, cell_of_range(this), how, cell_of_range(&source_range));
        check_range_exception(comparison.exception, u32::from(how))?;
        Ok(comparison.value)
    }

    /// Runs `method`, a range method that changes the tree, on `this` with `node` as its argument, and answers the
    /// fragment that it returns, if it returns one.
    #[inline(always)]
    fn change_contents(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        method: RangeContentsMethod,
        node: Option<DomNode>,
    ) -> WebIdlResult<Option<DomNode>> {
        let mut exception = HookException::new();
        // SAFETY: The slot holds no exception.
        let changed = unsafe {
            dom_bindings::range_change_contents(
                cx,
                cell_of_range(this),
                method,
                node.as_ref().map(DomNode::cell),
                &mut exception,
            )
        };
        match changed {
            Ok(fragment) => Ok(fragment.map(node_of)),
            Err(outcome) if outcome.exception == RangeException::CloneThrew => {
                Err(hook_exception(cx.vm(), &mut exception))
            }
            Err(outcome) => Err(range_outcome_exception(outcome)),
        }
    }

    // https://dom.spec.whatwg.org/#dom-range-deletecontents
    #[inline(always)]
    pub(crate) fn delete_contents(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        Self::change_contents(this, cx, RangeContentsMethod::DeleteContents, None)?;
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-range-extractcontents
    #[inline(always)]
    pub(crate) fn extract_contents(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        let fragment = Self::change_contents(this, cx, RangeContentsMethod::ExtractContents, None)?;
        Ok(fragment.expect("extractContents() returns a fragment"))
    }

    // https://dom.spec.whatwg.org/#dom-range-clonecontents
    #[inline(always)]
    pub(crate) fn clone_contents(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        let fragment = Self::change_contents(this, cx, RangeContentsMethod::CloneContents, None)?;
        Ok(fragment.expect("cloneContents() returns a fragment"))
    }

    // https://dom.spec.whatwg.org/#dom-range-insertnode
    #[inline(always)]
    pub(crate) fn insert_node(this: &Ref<Self>, cx: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<()> {
        Self::change_contents(this, cx, RangeContentsMethod::InsertNode, Some(node))?;
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-range-surroundcontents
    #[inline(always)]
    pub(crate) fn surround_contents(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        new_parent: DomNode,
    ) -> WebIdlResult<()> {
        Self::change_contents(this, cx, RangeContentsMethod::SurroundContents, Some(new_parent))?;
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-range-detach
    #[inline(always)]
    pub(crate) fn detach(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The detach() method steps are to do nothing.
        // NOTE: Its functionality (disabling a Range object) was removed, but the method itself is preserved for
        //       compatibility.
        Ok(())
    }

    // https://dom.spec.whatwg.org/#dom-range-ispointinrange
    #[inline(always)]
    pub(crate) fn is_point_in_range(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        node: DomNode,
        offset: u32,
    ) -> WebIdlResult<bool> {
        // SAFETY: The range and node are live, and the bindings run on the main thread.
        let comparison = unsafe { dom_bindings::range_is_point_in_range(cx, cell_of_range(this), node.cell(), offset) };
        check_range_exception(comparison.exception, offset)?;
        Ok(comparison.value != 0)
    }

    // https://dom.spec.whatwg.org/#dom-range-comparepoint
    #[inline(always)]
    pub(crate) fn compare_point(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        node: DomNode,
        offset: u32,
    ) -> WebIdlResult<i16> {
        // SAFETY: The range and node are live, and the bindings run on the main thread.
        let comparison = unsafe { dom_bindings::range_compare_point(cx, cell_of_range(this), node.cell(), offset) };
        check_range_exception(comparison.exception, offset)?;
        Ok(comparison.value)
    }

    // https://dom.spec.whatwg.org/#dom-range-intersectsnode
    #[inline(always)]
    pub(crate) fn intersects_node(this: &Ref<Self>, cx: &BrandedCallContext<'_>, node: DomNode) -> WebIdlResult<bool> {
        // SAFETY: The range and node are live, and the bindings run on the main thread.
        Ok(unsafe { dom_bindings::range_intersects_node(cx, cell_of_range(this), node.cell()) })
    }

    // https://dom.spec.whatwg.org/#dom-range-stringifier
    #[inline(always)]
    pub(crate) fn to_string(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::range_stringify(cx, cell_of_range(this)))
    }

    // https://drafts.csswg.org/cssom-view/#dom-range-getclientrects
    pub(crate) fn get_client_rects(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRectList>> {
        let rects = libweb_rust::dom::cssom_view::range_get_client_rects(cx, cell_of_range(this));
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

    // https://drafts.csswg.org/cssom-view/#dom-range-getboundingclientrect
    pub(crate) fn get_bounding_client_rect(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Ref<DOMRect>> {
        let rect = libweb_rust::dom::cssom_view::range_get_bounding_client_rect(cx, cell_of_range(this));
        Ok(dom_rect(cx, rect))
    }

    // https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
    pub(crate) fn create_contextual_fragment(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        string: TrustedHTMLOrDOMString,
    ) -> WebIdlResult<DomNode> {
        // 1. Let node be this's start node.
        // SAFETY: The node is wrapped before anything calls into C++.
        let node = node_of(unsafe { dom_bindings::range_start_container(cx, this.core.range()) });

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

        create_contextual_fragment_from_compliant_input(&node, cx, &compliant_string, trusted_options, true)
    }
}

/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_dom_range_create(
    start_container: &NodeCell,
    start_offset: u32,
    end_container: &NodeCell,
    end_offset: u32,
) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let (vm, cx) = unsafe {
        (
            vm_of_cell(core::ptr::from_ref(start_container).cast()),
            OnMainThreadByContract::new(),
        )
    };
    cell_into_abi(Range::create(
        vm,
        cx,
        (start_container, start_offset),
        (end_container, end_offset),
    ))
}

/// The createContextualFragment() method steps that follow the get trusted type compliant input algorithm, given node,
/// and runScripts for the SetHTMLUnsafeOptions dictionary of compliantOptions.
fn create_contextual_fragment_from_compliant_input(
    node: &DomNode,
    cx: impl OnMainThread,
    compliant_string: &Utf16String,
    trusted_options: Option<Ref<TrustedHTMLParserOptions>>,
    run_scripts: bool,
) -> WebIdlResult<DomNode> {
    let node_is_a = |class| dom_bindings::node_is_a(cx, node.cell(), class);

    // 3. Let element be null.
    // 4. If node implements Element, set element to node.
    // 5. Otherwise, if node implements Text or Comment node, set element to node's parent element.
    // NB: LibWeb leaves element null for a CDATASection node, which implements Text.
    let is_text_or_comment =
        (node_is_a(NodeClassId::Text) && !node_is_a(NodeClassId::CDATASection)) || node_is_a(NodeClassId::Comment);
    let element = if node_is_a(NodeClassId::Element) {
        Some(*node)
    } else if is_text_or_comment {
        // SAFETY: The node is wrapped before anything calls into C++.
        unsafe { dom_bindings::parent_element(cx, node.cell()) }.map(node_of)
    } else {
        None
    };

    // 6. If either element is null or all of the following are true:
    //    - element's node document is an HTML document;
    //    - element's local name is "html"; and
    //    - element's namespace is the HTML namespace,
    //    then set element to the result of creating an element given node's node document, "body", and the HTML
    //    namespace.
    // NB: LibWeb checks that element is an html element, which it also is in an XML document.
    let element = match element {
        Some(element) if !dom_bindings::node_is_a(cx, element.cell(), NodeClassId::HTMLHtmlElement) => element,
        _ => create_body_element(node)?,
    };

    // 7. Return the result of invoking the fragment parsing algorithm steps given element, compliantString,
    //    compliantOptions, and Legacy.
    fragment_parsing_algorithm_steps(
        &element,
        cx,
        compliant_string,
        InsertionOptions::legacy(trusted_options, run_scripts),
        FragmentParserMode::Legacy,
        FragmentFastPath::Allow,
    )
}

/// Runs createContextualFragment() on the range for C++, which has no Trusted Types step, with runScripts true if the
/// scripting mode is Fragment: the fragment, or null if the steps threw.
///
/// # Safety
///
/// The range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_dom_range_create_contextual_fragment(
    range: &RangeCell,
    string: usize,
    run_scripts: bool,
) -> *const NodeCell {
    // SAFETY: C++ gives its reference to the string.
    let string = unsafe { Utf16String::from_raw_owned(string) };
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    // 1. Let node be this's start node.
    // SAFETY: The node is wrapped before anything calls into C++.
    let node = node_of(unsafe { dom_bindings::range_start_container(cx, range.core()) });
    match create_contextual_fragment_from_compliant_input(&node, cx, &string, None, run_scripts) {
        Ok(fragment) => fragment.cell(),
        Err(_) => core::ptr::null(),
    }
}
