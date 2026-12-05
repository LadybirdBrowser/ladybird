/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Selection, https://w3c.github.io/selection-api/#selection-interface
//!
//! A selection holds its document, its range, which is a DOM::Range of the C++ code, its direction, and the caret
//! state that caret navigation keeps: the affinity of its focus and the preferred inline coordinate of vertical moves.
//! What changing the range does to the rest of the engine, such as associating the range with the selection, focusing
//! an editing host and ending typing coalescence, and what needs layout or the editing code, such as modify() and the
//! stringifier, stays behind hooks of the C++ code, in Selection/Selection.cpp, whose Selection::Selection is a thin
//! shell of the object for the C++ callers.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{ForeignCellSlot, Trace};
use libweb_rust::dom::bindings::{
    self as dom_bindings, RangeCell, RangeException, RangeInterface, RelativeBoundaryPointPosition, SetBoundaryPoints,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node, wrap_wrappable};
use crate::bindings::dom_range::{DomRange, range_exception};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, Exception, WebIdlResult};

unsafe extern "C" {
    /// A new live range of the document, at (document, 0).
    fn web_selection_create_range(document: *mut c_void) -> *mut c_void;
    /// Dissociates the range from the selection that is about to let go of it.
    fn web_selection_range_will_change(old_range: *mut c_void);
    /// Tells the rest of the engine that the range of the selection changed from the old range to the new one, either
    /// of which may be null, see Selection.cpp.
    fn web_selection_range_did_change(
        selection: *mut c_void,
        document: *mut c_void,
        old_range: *mut c_void,
        new_range: *mut c_void,
    );
    /// The stringifier of the selection of the document, whose range is the range, or null.
    fn web_selection_stringify(document: *mut c_void, range: *mut c_void) -> usize;
    /// Steps 5 to 11 of modify(), which need the directionality of the focus and caret navigation.
    fn web_selection_modify(selection: *mut c_void, move_selection: bool, direction: u8, granularity: u8);
}

/// https://w3c.github.io/selection-api/#dfn-direction
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Forwards,
    Backwards,
    Directionless,
}

/// An exception that a method of a selection throws, which SelectionOutcome carries to the C++ callers.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionException {
    None,
    CollapseDocumentType,
    CollapseOffsetOutOfRange,
    CollapseToStartOfEmpty,
    CollapseToEndOfEmpty,
    ExtendEmpty,
    AnchorOffsetOutOfRange,
    FocusOffsetOutOfRange,
    SelectAllChildrenDocumentType,
    /// A range method threw, the RangeException of the outcome, with its argument.
    Range,
}

/// What a method of a selection that the C++ callers call answers: none, or the exception it throws.
#[repr(C)]
pub(crate) struct SelectionOutcome {
    exception: SelectionException,
    range_exception: RangeException,
    argument: u32,
}

/// The exception of a method of a selection.
#[derive(Clone, Copy)]
enum SelectionError {
    Selection(SelectionException),
    Range(RangeException, u32),
}

impl SelectionError {
    fn into_exception(self) -> Exception {
        let (name, message) = match self {
            Self::Range(exception, argument) => return range_exception(exception, argument),
            Self::Selection(exception) => match exception {
                SelectionException::CollapseDocumentType => {
                    ("InvalidNodeTypeError", "Selection.collapse() with DocumentType node")
                }
                SelectionException::CollapseOffsetOutOfRange => (
                    "IndexSizeError",
                    "Selection.collapse() with offset longer than node's length",
                ),
                SelectionException::CollapseToStartOfEmpty => {
                    ("InvalidStateError", "Selection.collapse_to_start() on empty range")
                }
                SelectionException::CollapseToEndOfEmpty => {
                    ("InvalidStateError", "Selection.collapse_to_end() on empty range")
                }
                SelectionException::ExtendEmpty => ("InvalidStateError", "Selection.extend() on empty range"),
                SelectionException::AnchorOffsetOutOfRange => {
                    ("IndexSizeError", "Anchor offset points outside of the anchor node")
                }
                SelectionException::FocusOffsetOutOfRange => {
                    ("IndexSizeError", "Focus offset points outside of the focus node")
                }
                SelectionException::SelectAllChildrenDocumentType => (
                    "InvalidNodeTypeError",
                    "Selection.selectAllChildren() with DocumentType node",
                ),
                SelectionException::None | SelectionException::Range => {
                    unreachable!("an error is an exception")
                }
            },
        };
        Exception::Dom(name, Utf16String::from_utf8(message))
    }

    fn into_outcome(self) -> SelectionOutcome {
        match self {
            Self::Selection(exception) => SelectionOutcome {
                exception,
                range_exception: RangeException::None,
                argument: 0,
            },
            Self::Range(range_exception, argument) => SelectionOutcome {
                exception: SelectionException::Range,
                range_exception,
                argument,
            },
        }
    }
}

type SelectionResult = Result<(), SelectionError>;

fn into_webidl(result: SelectionResult) -> WebIdlResult<()> {
    result.map_err(SelectionError::into_exception)
}

fn into_outcome(result: SelectionResult) -> SelectionOutcome {
    match result {
        Ok(()) => SelectionOutcome {
            exception: SelectionException::None,
            range_exception: RangeException::None,
            argument: 0,
        },
        Err(error) => error.into_outcome(),
    }
}

/// A boundary point, https://dom.spec.whatwg.org/#concept-range-bp, whose node the range or the caller keeps alive.
type BoundaryPoint<'a> = (&'a NodeCell, u32);

/// https://dom.spec.whatwg.org/#concept-range-bp-position
fn position(a: BoundaryPoint<'_>, b: BoundaryPoint<'_>) -> RelativeBoundaryPointPosition {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    unsafe { dom_bindings::position_of_boundary_point(a.0, a.1, b.0, b.1) }
}

fn same_node(a: &NodeCell, b: &NodeCell) -> bool {
    core::ptr::eq(a, b)
}

fn range_cell<'a>(range: NonNull<c_void>) -> &'a RangeCell {
    // SAFETY: The caller holds the live range.
    unsafe { range.cast::<RangeCell>().as_ref() }
}

/// Sets the start or end of the range to the boundary point, as Range::set_start() and Range::set_end() do.
fn set_boundary_point(
    range: &RangeCell,
    (node, offset): BoundaryPoint<'_>,
    method: SetBoundaryPoints,
) -> SelectionResult {
    // SAFETY: The range and the node are live, and the bindings run on the main thread.
    match unsafe { dom_bindings::range_set_boundary_points(range, node, method) } {
        RangeException::None => Ok(()),
        exception => Err(SelectionError::Range(exception, offset)),
    }
}

fn set_start(range: &RangeCell, point: BoundaryPoint<'_>) -> SelectionResult {
    set_boundary_point(range, point, SetBoundaryPoints::SetStart(point.1))
}

fn set_end(range: &RangeCell, point: BoundaryPoint<'_>) -> SelectionResult {
    set_boundary_point(range, point, SetBoundaryPoints::SetEnd(point.1))
}

/// https://dom.spec.whatwg.org/#concept-node-length
fn length(node: &NodeCell) -> usize {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::node_length(node) }
}

/// Whether the offset is longer than the node's length.
fn is_longer_than_length(offset: u32, node: &NodeCell) -> bool {
    usize::try_from(offset).is_ok_and(|offset| offset > length(node))
}

fn is_document_type(node: &NodeCell) -> bool {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::node_type(node) == 10 }
}

/// https://dom.spec.whatwg.org/#concept-tree-root
fn root(node: &NodeCell) -> &NodeCell {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::get_root_node(node, false) }
}

/// https://dom.spec.whatwg.org/#concept-shadow-including-root
fn shadow_including_root(node: &NodeCell) -> &NodeCell {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::get_root_node(node, true) }
}

fn node_of(node: CppInterface) -> DomNode {
    DomNode::of_wrapper(&node.wrapper(), NodeClassId::Node).expect("the bindings converted the value to a Node")
}

// https://w3c.github.io/selection-api/#selection-interface
#[derive(Trace)]
pub(crate) struct Selection {
    // https://w3c.github.io/selection-api/#dfn-empty
    // Each selection can be associated with a single range. The DOM::Range, or none.
    range: ForeignCellSlot,

    // NB: The document that the selection is associated with.
    document: CppCell,

    #[gc(untraced)]
    direction: Cell<Direction>,

    // NB: Which visual line the focus renders on when it sits at a soft wrap boundary, a TextAffinity. Every change of
    //     the range resets it to Downstream, and caret navigation sets it after moving.
    #[gc(untraced)]
    focus_affinity: Cell<u8>,

    // NB: The raw CSSPixels of the inline-axis coordinate that the first of a run of vertical moves chose, which the
    //     next ones keep. Every change of the range clears it.
    #[gc(untraced)]
    preferred_inline_coordinate: Cell<Option<i32>>,
}

impl Wrappable for Selection {}

impl Selection {
    fn document(&self) -> &NodeCell {
        // SAFETY: The selection keeps its document alive.
        unsafe { &*self.document.as_ptr().cast_const().cast::<NodeCell>() }
    }

    fn range(&self) -> Option<&RangeCell> {
        // SAFETY: The selection keeps its range alive.
        self.range
            .get()
            .map(|range| unsafe { range.cast::<RangeCell>().as_ref() })
    }

    fn start(&self) -> Option<BoundaryPoint<'_>> {
        let range = self.range()?;
        // SAFETY: The range is live, and the bindings run on the main thread.
        Some(unsafe {
            (
                dom_bindings::range_start_container(range),
                dom_bindings::range_start_offset(range),
            )
        })
    }

    fn end(&self) -> Option<BoundaryPoint<'_>> {
        let range = self.range()?;
        // SAFETY: The range is live, and the bindings run on the main thread.
        Some(unsafe {
            (
                dom_bindings::range_end_container(range),
                dom_bindings::range_end_offset(range),
            )
        })
    }

    /// https://w3c.github.io/selection-api/#dfn-anchor
    fn anchor(&self) -> Option<BoundaryPoint<'_>> {
        if self.direction.get() == Direction::Forwards {
            return self.start();
        }
        self.end()
    }

    /// https://w3c.github.io/selection-api/#dfn-focus
    fn focus(&self) -> Option<BoundaryPoint<'_>> {
        if self.direction.get() == Direction::Forwards {
            return self.end();
        }
        self.start()
    }

    /// https://w3c.github.io/selection-api/#dfn-empty
    fn is_empty(&self) -> bool {
        // Each selection can be associated with a single range.
        // When there is no range associated with the selection, the selection is empty.
        // The selection must be initially empty.
        self.range.get().is_none()
    }

    fn is_shadow_including_inclusive_ancestor_of_document(&self, node: &NodeCell) -> bool {
        // SAFETY: The nodes are live, and the bindings run on the main thread.
        unsafe { dom_bindings::is_shadow_including_inclusive_ancestor_of(self.document(), node) }
    }

    fn new_range(&self) -> NonNull<c_void> {
        // SAFETY: The document is live.
        NonNull::new(unsafe { web_selection_create_range(self.document.as_ptr()) }).expect("C++ creates a range")
    }

    fn set_range(this: &Ref<Self>, range: Option<NonNull<c_void>>) {
        let old_range = this.range.get();
        if old_range == range {
            return;
        }

        if let Some(old_range) = old_range {
            // SAFETY: The selection keeps the old range alive for the call.
            unsafe { web_selection_range_will_change(old_range.as_ptr()) };
        }

        // SAFETY: The caller holds the live range, if any, which the selection then keeps alive.
        unsafe { this.range.set(range) };
        this.focus_affinity.set(0);
        this.preferred_inline_coordinate.set(None);

        // NB: The old range stays alive on the stack, where the conservative scan finds it.
        // SAFETY: The selection, the document and the ranges are live.
        unsafe {
            web_selection_range_did_change(
                cell_into_abi(*this),
                this.document.as_ptr(),
                old_range.map_or(core::ptr::null_mut(), NonNull::as_ptr),
                range.map_or(core::ptr::null_mut(), NonNull::as_ptr),
            );
        }
    }

    fn is_collapsed_steps(&self) -> bool {
        // The attribute must return true if and only if the anchor and focus are the same (including if both are
        // null). Otherwise it must return false.
        let (Some(anchor), Some(focus), Some(start), Some(end)) =
            (self.anchor(), self.focus(), self.start(), self.end())
        else {
            return true;
        };
        same_node(anchor.0, focus.0) && start.1 == end.1
    }

    // https://w3c.github.io/selection-api/#dom-selection-anchornode
    pub(crate) fn anchor_node(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.anchor().map(|(node, _)| node_to_js(cx, node)))
    }

    // https://w3c.github.io/selection-api/#dom-selection-anchoroffset
    pub(crate) fn anchor_offset(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(self.anchor().map_or(0, |(_, offset)| offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-focusnode
    pub(crate) fn focus_node(&self, cx: &mut CallContext) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.focus().map(|(node, _)| node_to_js(cx, node)))
    }

    // https://w3c.github.io/selection-api/#dom-selection-focusoffset
    pub(crate) fn focus_offset(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(self.focus().map_or(0, |(_, offset)| offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-iscollapsed
    pub(crate) fn is_collapsed(&self, _: &mut CallContext) -> WebIdlResult<bool> {
        Ok(self.is_collapsed_steps())
    }

    // https://w3c.github.io/selection-api/#dom-selection-rangecount
    pub(crate) fn range_count(&self, _: &mut CallContext) -> WebIdlResult<u32> {
        Ok(u32::from(!self.is_empty()))
    }

    // https://w3c.github.io/selection-api/#dom-selection-type
    pub(crate) fn r#type(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        let Some(range) = self.range() else {
            return Ok(Utf16String::from_utf8("None"));
        };
        // SAFETY: The range is live.
        if unsafe { dom_bindings::range_collapsed(range) } {
            return Ok(Utf16String::from_utf8("Caret"));
        }
        Ok(Utf16String::from_utf8("Range"))
    }

    // https://w3c.github.io/selection-api/#dom-selection-direction
    pub(crate) fn direction(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from_utf8(match (self.is_empty(), self.direction.get()) {
            (true, _) | (false, Direction::Directionless) => "none",
            (false, Direction::Forwards) => "forward",
            (false, Direction::Backwards) => "backward",
        }))
    }

    // https://w3c.github.io/selection-api/#dom-selection-getrangeat
    pub(crate) fn get_range_at(&self, cx: &mut CallContext, index: u32) -> WebIdlResult<CppInterface> {
        // The method must throw an IndexSizeError exception if index is not 0, or if this is empty or either focus or
        // anchor is not in the document tree.
        let is_in_document_tree = |point: Option<BoundaryPoint<'_>>| {
            // SAFETY: The node is live, and the bindings run on the main thread.
            point.is_some_and(|(node, _)| same_node(unsafe { dom_bindings::node_document(node) }, self.document()))
        };
        let is_focus_in_document_tree = is_in_document_tree(self.focus());
        let is_anchor_in_document_tree = is_in_document_tree(self.anchor());
        let range = match self.range.get() {
            Some(range) if index == 0 && is_focus_in_document_tree && is_anchor_in_document_tree => range,
            _ => {
                return Err(Exception::Dom(
                    "IndexSizeError",
                    Utf16String::from_utf8("Selection.getRangeAt() on empty Selection or with invalid argument"),
                ));
            }
        };

        // Otherwise, it must return a reference to (not a copy of) this's range.
        // SAFETY: The selection keeps the range alive, a Bindings::GCAllocatedWrappable whose wrapper is a wrapper of a
        //         Range.
        Ok(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, range)) })
    }

    fn add_range_steps(this: &Ref<Self>, range: &RangeCell) {
        // 1. If the root of the range's boundary points are not the document associated with this, abort these steps.
        // SAFETY: The range is live, and the bindings run on the main thread.
        let start_container = unsafe { dom_bindings::range_start_container(range) };
        if !same_node(root(start_container), this.document()) {
            return;
        }

        // 2. If rangeCount is not 0, abort these steps.
        if !this.is_empty() {
            return;
        }

        // 3. Set this's range to range by a strong reference (not by making a copy).
        Self::set_range(this, Some(NonNull::from(range).cast()));

        // AD-HOC: WPT selection/removeAllRanges.html and selection/addRange.htm expect this
        this.direction.set(Direction::Forwards);
    }

    // https://w3c.github.io/selection-api/#dom-selection-addrange
    pub(crate) fn add_range(this: &Ref<Self>, _: &mut CallContext, range: CppInterface) -> WebIdlResult<()> {
        let range = DomRange::of_wrapper(&range.wrapper(), RangeInterface::Range)
            .expect("the bindings converted the value to a Range");
        Self::add_range_steps(this, range.cell());
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-removerange
    pub(crate) fn remove_range(this: &Ref<Self>, _: &mut CallContext, range: CppInterface) -> WebIdlResult<()> {
        let range = DomRange::of_wrapper(&range.wrapper(), RangeInterface::Range)
            .expect("the bindings converted the value to a Range");

        // The method must make this empty by disassociating its range if this's range is range.
        if this.range.get() == Some(NonNull::from(range.cell()).cast()) {
            Self::set_range(this, None);
            return Ok(());
        }

        // Otherwise, it must throw a NotFoundError.
        Err(Exception::Dom(
            "NotFoundError",
            Utf16String::from_utf8("Selection.removeRange() with invalid argument"),
        ))
    }

    fn remove_all_ranges_steps(this: &Ref<Self>) {
        // The method must make this empty by disassociating its range if this has an associated range.
        Self::set_range(this, None);
    }

    // https://w3c.github.io/selection-api/#dom-selection-removeallranges
    pub(crate) fn remove_all_ranges(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        Self::remove_all_ranges_steps(this);
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-empty
    pub(crate) fn empty(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        // The method must be an alias, and behave identically, to removeAllRanges().
        Self::remove_all_ranges_steps(this);
        Ok(())
    }

    fn collapse_steps(this: &Ref<Self>, node: Option<&NodeCell>, offset: u32) -> SelectionResult {
        // 1. If node is null, this method must behave identically as removeAllRanges() and abort these steps.
        let Some(node) = node else {
            Self::remove_all_ranges_steps(this);
            return Ok(());
        };

        // 2. If node is a DocumentType, throw an InvalidNodeTypeError exception and abort these steps.
        if is_document_type(node) {
            return Err(SelectionError::Selection(SelectionException::CollapseDocumentType));
        }

        // 3. The method must throw an IndexSizeError exception if offset is longer than node's length and abort these
        //    steps.
        if is_longer_than_length(offset, node) {
            return Err(SelectionError::Selection(SelectionException::CollapseOffsetOutOfRange));
        }

        // 4. If document associated with this is not a shadow-including inclusive ancestor of node, abort these steps.
        if !this.is_shadow_including_inclusive_ancestor_of_document(node) {
            return Ok(());
        }

        // 5. Otherwise, let newRange be a new range.
        let new_range = this.new_range();

        // 6. Set the start the start and the end of newRange to (node, offset).
        set_start(range_cell(new_range), (node, offset))?;

        // 7. Set this's range to newRange.
        Self::set_range(this, Some(new_range));
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapse
    pub(crate) fn collapse(
        this: &Ref<Self>,
        _: &mut CallContext,
        node: Option<CppInterface>,
        offset: u32,
    ) -> WebIdlResult<()> {
        let node = node.map(node_of);
        into_webidl(Self::collapse_steps(this, node.as_ref().map(DomNode::cell), offset))
    }

    // https://w3c.github.io/selection-api/#dom-selection-setposition
    pub(crate) fn set_position(
        this: &Ref<Self>,
        _: &mut CallContext,
        node: Option<CppInterface>,
        offset: u32,
    ) -> WebIdlResult<()> {
        // The method must be an alias, and behave identically, to collapse().
        let node = node.map(node_of);
        into_webidl(Self::collapse_steps(this, node.as_ref().map(DomNode::cell), offset))
    }

    fn collapse_to_steps(this: &Ref<Self>, to_start: bool) -> SelectionResult {
        // 1. The method must throw InvalidStateError exception if the this is empty.
        let (Some(start), Some(end)) = (this.start(), this.end()) else {
            return Err(SelectionError::Selection(match to_start {
                true => SelectionException::CollapseToStartOfEmpty,
                false => SelectionException::CollapseToEndOfEmpty,
            }));
        };
        let point = if to_start { start } else { end };

        // 2. Otherwise, it must create a new range
        let new_range = this.new_range();

        // 3. Set the start both its start and end to the start of this's range
        set_start(range_cell(new_range), point)?;
        set_end(range_cell(new_range), point)?;

        // 4. Then set this's range to the newly-created range.
        Self::set_range(this, Some(new_range));
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapsetostart
    pub(crate) fn collapse_to_start(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        into_webidl(Self::collapse_to_steps(this, true))
    }

    // https://w3c.github.io/selection-api/#dom-selection-collapsetoend
    pub(crate) fn collapse_to_end(this: &Ref<Self>, _: &mut CallContext) -> WebIdlResult<()> {
        into_webidl(Self::collapse_to_steps(this, false))
    }

    fn extend_steps(this: &Ref<Self>, node: &NodeCell, offset: u32) -> SelectionResult {
        // 1. If the document associated with this is not a shadow-including inclusive ancestor of node, abort these
        //    steps.
        if !this.is_shadow_including_inclusive_ancestor_of_document(node) {
            return Ok(());
        }

        // 2. If this is empty, throw an InvalidStateError exception and abort these steps.
        let (Some(old_anchor), Some(start)) = (this.anchor(), this.start()) else {
            return Err(SelectionError::Selection(SelectionException::ExtendEmpty));
        };

        // 3. Let oldAnchor and oldFocus be the this's anchor and focus, and let newFocus be the boundary point (node,
        //    offset).
        let new_focus = (node, offset);

        // 4. Let newRange be a new range.
        let new_range = this.new_range();
        let new_range_cell = range_cell(new_range);

        let old_anchor_and_new_focus_have_the_same_shadow_including_root =
            same_node(shadow_including_root(old_anchor.0), shadow_including_root(node));

        // 5. If node's root is not the same as the this's range's root, set the start newRange's start and end to
        //    newFocus.
        if !same_node(root(node), root(start.0)) || !old_anchor_and_new_focus_have_the_same_shadow_including_root {
            set_start(new_range_cell, new_focus)?;
            set_end(new_range_cell, new_focus)?;
        }
        // 6. Otherwise, if oldAnchor is before or equal to newFocus, set the start newRange's start to oldAnchor, then
        //    set its end to newFocus.
        else if position(old_anchor, new_focus) != RelativeBoundaryPointPosition::After {
            set_start(new_range_cell, old_anchor)?;
            set_end(new_range_cell, new_focus)?;
        }
        // 7. Otherwise, set the start newRange's start to newFocus, then set its end to oldAnchor.
        else {
            set_start(new_range_cell, new_focus)?;
            set_end(new_range_cell, old_anchor)?;
        }

        // NB: Setting the range lets go of the old one, which the anchor is in. The conservative scan finds the
        //     anchor's node on the stack, which keeps it alive until the direction is set, as in C++.

        // 8. Set this's range to newRange.
        Self::set_range(this, Some(new_range));

        // 9. If newFocus is before oldAnchor, set this's direction to backwards. Otherwise, set it to forwards.
        if old_anchor_and_new_focus_have_the_same_shadow_including_root
            && position(new_focus, old_anchor) == RelativeBoundaryPointPosition::Before
        {
            this.direction.set(Direction::Backwards);
        } else {
            this.direction.set(Direction::Forwards);
        }
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-extend
    pub(crate) fn extend(this: &Ref<Self>, _: &mut CallContext, node: CppInterface, offset: u32) -> WebIdlResult<()> {
        let node = node_of(node);
        into_webidl(Self::extend_steps(this, node.cell(), offset))
    }

    fn set_base_and_extent_steps(
        this: &Ref<Self>,
        anchor: BoundaryPoint<'_>,
        focus: BoundaryPoint<'_>,
    ) -> SelectionResult {
        // 1. If anchorOffset is longer than anchorNode's length or if focusOffset is longer than focusNode's length,
        //    throw an IndexSizeError exception and abort these steps.
        if is_longer_than_length(anchor.1, anchor.0) {
            return Err(SelectionError::Selection(SelectionException::AnchorOffsetOutOfRange));
        }
        if is_longer_than_length(focus.1, focus.0) {
            return Err(SelectionError::Selection(SelectionException::FocusOffsetOutOfRange));
        }

        // 2. If document associated with this is not a shadow-including inclusive ancestor of anchorNode or focusNode,
        //    abort these steps.
        if !this.is_shadow_including_inclusive_ancestor_of_document(anchor.0)
            || !this.is_shadow_including_inclusive_ancestor_of_document(focus.0)
        {
            return Ok(());
        }

        // 3. Let anchor be the boundary point (anchorNode, anchorOffset) and let focus be the boundary point
        //    (focusNode, focusOffset).

        // 4. Let newRange be a new range.
        let new_range = this.new_range();
        let new_range_cell = range_cell(new_range);

        // 5. If anchor is before focus, set the start the newRange's start to anchor and its end to focus. Otherwise,
        //    set the start them to focus and anchor respectively.
        let position_of_anchor_relative_to_focus = position(anchor, focus);
        if position_of_anchor_relative_to_focus == RelativeBoundaryPointPosition::Before {
            set_start(new_range_cell, anchor)?;
            set_end(new_range_cell, focus)?;
        } else {
            set_start(new_range_cell, focus)?;
            set_end(new_range_cell, anchor)?;
        }

        // 6. Set this's range to newRange.
        Self::set_range(this, Some(new_range));

        // 7. If focus is before anchor, set this's direction to backwards. Otherwise, set it to forwards
        // NOTE: "Otherwise" can be seen as "focus is equal to or after anchor".
        if position_of_anchor_relative_to_focus == RelativeBoundaryPointPosition::After {
            this.direction.set(Direction::Backwards);
        } else {
            this.direction.set(Direction::Forwards);
        }
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-setbaseandextent
    pub(crate) fn set_base_and_extent(
        this: &Ref<Self>,
        _: &mut CallContext,
        anchor_node: CppInterface,
        anchor_offset: u32,
        focus_node: CppInterface,
        focus_offset: u32,
    ) -> WebIdlResult<()> {
        let (anchor_node, focus_node) = (node_of(anchor_node), node_of(focus_node));
        into_webidl(Self::set_base_and_extent_steps(
            this,
            (anchor_node.cell(), anchor_offset),
            (focus_node.cell(), focus_offset),
        ))
    }

    fn select_all_children_steps(this: &Ref<Self>, node: &NodeCell) -> SelectionResult {
        // 1. If node is a DocumentType, throw an InvalidNodeTypeError exception and abort these steps.
        if is_document_type(node) {
            return Err(SelectionError::Selection(
                SelectionException::SelectAllChildrenDocumentType,
            ));
        }

        // 2. If node's root is not the document associated with this, abort these steps.
        if !same_node(root(node), this.document()) {
            return Ok(());
        }

        // 3. Let newRange be a new range and childCount be the number of children of node.
        let new_range = this.new_range();
        // SAFETY: The node is live, and the bindings run on the main thread.
        let child_count = unsafe { dom_bindings::child_count(node) };

        // 4. Set newRange's start to (node, 0).
        set_start(range_cell(new_range), (node, 0))?;

        // 5. Set newRange's end to (node, childCount).
        // NB: The offset is an unsigned long, as in C++.
        set_end(range_cell(new_range), (node, child_count as u32))?;

        // 6. Set this's range to newRange.
        Self::set_range(this, Some(new_range));

        // 7. Set this's direction to forwards.
        this.direction.set(Direction::Forwards);
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-selectallchildren
    pub(crate) fn select_all_children(this: &Ref<Self>, _: &mut CallContext, node: CppInterface) -> WebIdlResult<()> {
        let node = node_of(node);
        into_webidl(Self::select_all_children_steps(this, node.cell()))
    }

    // https://w3c.github.io/selection-api/#dom-selection-modify
    pub(crate) fn modify(
        this: &Ref<Self>,
        _: &mut CallContext,
        alter: Option<Utf16String>,
        direction: Option<Utf16String>,
        granularity: Option<Utf16String>,
    ) -> WebIdlResult<()> {
        let index_of = |value: &Option<Utf16String>, candidates: &[&str]| {
            let value = value.as_ref()?.to_ascii_lowercase();
            candidates.iter().position(|candidate| value == *candidate)
        };

        // 1. If alter is not ASCII case-insensitive match with "extend" or "move", abort these steps.
        let Some(alter) = index_of(&alter, &["extend", "move"]) else {
            return Ok(());
        };

        // 2. If direction is not ASCII case-insensitive match with "forward", "backward", "left", or "right", abort
        //    these steps.
        let Some(direction) = index_of(&direction, &["forward", "backward", "left", "right"]) else {
            return Ok(());
        };

        // 3. If granularity is not ASCII case-insensitive match with "character", "word", "sentence", "line",
        //    "paragraph", "lineboundary", "sentenceboundary", "paragraphboundary", "documentboundary", abort these
        //    steps.
        let Some(granularity) = index_of(
            &granularity,
            &[
                "character",
                "word",
                "line",
                "lineboundary",
                "sentence",
                "paragraph",
                "sentenceboundary",
                "paragraphboundary",
                "documentboundary",
            ],
        ) else {
            return Ok(());
        };

        // 4. If this selection is empty, abort these steps.
        if this.is_empty() || this.focus().is_none() {
            return Ok(());
        }

        // TODO: Implement the sentence, paragraph, and document granularity options.
        // NB: The hook runs steps 5 to 11, for the granularities that come first above.
        if granularity > 3 {
            return Ok(());
        }
        // SAFETY: The selection is live.
        unsafe { web_selection_modify(cell_into_abi(*this), alter == 1, direction as u8, granularity as u8) };
        Ok(())
    }

    // https://w3c.github.io/selection-api/#dom-selection-deletefromdocument
    pub(crate) fn delete_from_document(&self, cx: &mut CallContext) -> WebIdlResult<()> {
        // The method must invoke deleteContents() on this's range if this is not empty.
        // Otherwise the method must do nothing.
        let Some(range) = self.range() else {
            return Ok(());
        };
        // SAFETY: The selection keeps the range alive.
        let range = unsafe { DomRange::from_cell(range) };
        crate::dom::range::delete_contents(&range, cx)
    }

    fn contains_node_steps(&self, node: &NodeCell, allow_partial_containment: bool) -> bool {
        // The method must return false if this is empty or if node's root is not the document associated with this.
        let (Some(start), Some(end)) = (self.start(), self.end()) else {
            return false;
        };
        // NB: The range's boundary points can be in a tree that's not connected to the document (for example, inside
        //     the shadow tree of a removed host). Such a range isn't comparable with a node in the document.
        if !same_node(shadow_including_root(start.0), self.document()) {
            return false;
        }
        if !same_node(root(node), self.document()) {
            return false;
        }

        let is_before_or_equal = |position| {
            matches!(
                position,
                RelativeBoundaryPointPosition::Before | RelativeBoundaryPointPosition::Equal
            )
        };
        let is_equal_or_after = |position| {
            matches!(
                position,
                RelativeBoundaryPointPosition::Equal | RelativeBoundaryPointPosition::After
            )
        };

        // Otherwise, if allowPartialContainment is false, the method must return true if and only if start of its
        // range is before or visually equivalent to the first boundary point in the node and end of its range is after
        // or visually equivalent to the last boundary point in the node.
        if !allow_partial_containment {
            return is_before_or_equal(position(start, (node, 0)))
                && is_equal_or_after(position(end, (node, length(node) as u32)));
        }

        // If allowPartialContainment is true, the method must return true if and only if start of its range is before
        // or visually equivalent to the last boundary point in the node and end of its range is after or visually
        // equivalent to the first boundary point in the node.
        is_before_or_equal(position(start, (node, length(node) as u32))) && is_equal_or_after(position(end, (node, 0)))
    }

    // https://w3c.github.io/selection-api/#dom-selection-containsnode
    pub(crate) fn contains_node(
        &self,
        _: &mut CallContext,
        node: CppInterface,
        allow_partial_containment: bool,
    ) -> WebIdlResult<bool> {
        let node = node_of(node);
        Ok(self.contains_node_steps(node.cell(), allow_partial_containment))
    }

    fn stringify(&self) -> Utf16String {
        // SAFETY: The document and the range are live, and C++ returns a string whose reference passes to the caller.
        unsafe {
            Utf16String::from_raw_owned(web_selection_stringify(
                self.document.as_ptr(),
                self.range.get().map_or(core::ptr::null_mut(), NonNull::as_ptr),
            ))
        }
    }

    // https://w3c.github.io/selection-api/#dom-selection-stringifier
    pub(crate) fn to_string(&self, _: &mut CallContext) -> WebIdlResult<Utf16String> {
        Ok(self.stringify())
    }
}

fn node_to_js(cx: &CallContext, node: &NodeCell) -> CppInterface {
    // SAFETY: The range keeps the node alive, and the wrapper is a wrapper of a Node.
    unsafe { CppInterface::from_wrapper(wrap_node(cx, DomNode::from_cell(node))) }
}

fn null_or(node: Option<BoundaryPoint<'_>>) -> *mut c_void {
    node.map_or(core::ptr::null_mut(), |(node, _)| {
        core::ptr::from_ref(node).cast_mut().cast()
    })
}

fn selection_of(selection: &InterfaceCell) -> Ref<Selection> {
    selection.object::<Selection>()
}

fn node_from_abi<'a>(node: *mut c_void) -> Option<&'a NodeCell> {
    // SAFETY: C++ passes a live node, or null.
    NonNull::new(node).map(|node| unsafe { node.cast::<NodeCell>().as_ref() })
}

/// A new selection of the document, which C++ creates as it initializes the document.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    let vm = document.vm();
    let document = CppCell::from_lent(document);
    let selection = allocate(vm, |_| Selection {
        range: ForeignCellSlot::empty(),
        document,
        direction: Cell::new(Direction::Directionless),
        focus_affinity: Cell::new(0),
        preferred_inline_coordinate: Cell::new(None),
    });
    cell_into_abi(selection)
}

/// The DOM::Range of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_range(selection: &InterfaceCell) -> *mut c_void {
    selection.implementation::<Selection>().range.as_ptr()
}

/// The DOM::Document of the selection.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_document(selection: &InterfaceCell) -> *mut c_void {
    selection.implementation::<Selection>().document.as_ptr()
}

/// The node of the anchor of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_anchor_node(selection: &InterfaceCell) -> *mut c_void {
    null_or(selection.implementation::<Selection>().anchor())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_anchor_offset(selection: &InterfaceCell) -> u32 {
    selection
        .implementation::<Selection>()
        .anchor()
        .map_or(0, |(_, offset)| offset)
}

/// The node of the focus of the selection, or null.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_node(selection: &InterfaceCell) -> *mut c_void {
    null_or(selection.implementation::<Selection>().focus())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_offset(selection: &InterfaceCell) -> u32 {
    selection
        .implementation::<Selection>()
        .focus()
        .map_or(0, |(_, offset)| offset)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_is_collapsed(selection: &InterfaceCell) -> bool {
    selection.implementation::<Selection>().is_collapsed_steps()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_add_range(selection: &InterfaceCell, range: *mut c_void) {
    let range = range_cell(NonNull::new(range).expect("C++ passes a range"));
    Selection::add_range_steps(&selection_of(selection), range);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_remove_all_ranges(selection: &InterfaceCell) {
    Selection::remove_all_ranges_steps(&selection_of(selection));
}

/// collapse(), with a null node or not.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_collapse(
    selection: &InterfaceCell,
    node: *mut c_void,
    offset: u32,
) -> SelectionOutcome {
    into_outcome(Selection::collapse_steps(
        &selection_of(selection),
        node_from_abi(node),
        offset,
    ))
}

/// collapseToStart() if `to_start`, otherwise collapseToEnd().
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_collapse_to(selection: &InterfaceCell, to_start: bool) -> SelectionOutcome {
    into_outcome(Selection::collapse_to_steps(&selection_of(selection), to_start))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_extend(selection: &InterfaceCell, node: &NodeCell, offset: u32) -> SelectionOutcome {
    into_outcome(Selection::extend_steps(&selection_of(selection), node, offset))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_base_and_extent(
    selection: &InterfaceCell,
    anchor_node: &NodeCell,
    anchor_offset: u32,
    focus_node: &NodeCell,
    focus_offset: u32,
) -> SelectionOutcome {
    into_outcome(Selection::set_base_and_extent_steps(
        &selection_of(selection),
        (anchor_node, anchor_offset),
        (focus_node, focus_offset),
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_select_all_children(selection: &InterfaceCell, node: &NodeCell) -> SelectionOutcome {
    into_outcome(Selection::select_all_children_steps(&selection_of(selection), node))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_contains_node(
    selection: &InterfaceCell,
    node: &NodeCell,
    allow_partial_containment: bool,
) -> bool {
    selection
        .implementation::<Selection>()
        .contains_node_steps(node, allow_partial_containment)
}

/// The stringifier of the selection, as a string whose reference passes to C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_to_string(selection: &InterfaceCell) -> usize {
    selection.implementation::<Selection>().stringify().into_raw()
}

/// The TextAffinity of the focus of the selection.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_focus_affinity(selection: &InterfaceCell) -> u8 {
    selection.implementation::<Selection>().focus_affinity.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_focus_affinity(selection: &InterfaceCell, affinity: u8) {
    selection.implementation::<Selection>().focus_affinity.set(affinity);
}

/// Whether the selection has a preferred inline coordinate, which it writes to `coordinate` as raw CSSPixels.
#[unsafe(no_mangle)]
pub extern "C" fn web_selection_preferred_inline_coordinate(selection: &InterfaceCell, coordinate: &mut i32) -> bool {
    match selection
        .implementation::<Selection>()
        .preferred_inline_coordinate
        .get()
    {
        Some(value) => {
            *coordinate = value;
            true
        }
        None => false,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_selection_set_preferred_inline_coordinate(
    selection: &InterfaceCell,
    has_coordinate: bool,
    coordinate: i32,
) {
    selection
        .implementation::<Selection>()
        .preferred_inline_coordinate
        .set(has_coordinate.then_some(coordinate));
}
