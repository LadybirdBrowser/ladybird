/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of a selection and the algorithms that change it, https://w3c.github.io/selection-api/#selection-interface
//!
//! A selection holds its document, its range, which is a DOM::Range of the C++ code, its direction, and the caret
//! state that caret navigation keeps: the affinity of its focus and the preferred inline coordinate of vertical moves.
//! The Rust bindings embed the core in the Selection object of the IDL, and the document holds that object, so the
//! editing algorithms read and change the selection of a document without leaving Rust. Making a range and what
//! changing the range does to the rest of the engine, such as associating the range with the selection, invalidating
//! the painted selection and scheduling a selectionchange event, stay behind hooks of the C++ code, in
//! Selection/Selection.cpp.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_core::{DOCUMENT_EDITING_HAS_BROWSING_CONTEXT, NodeMember, NodeType};
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::range::{
    RangeCell, RangeException, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point,
    range_boundary_points, start_and_end_after_setting,
};
use crate::dom::trace::WrappableMember;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// How many bytes into the cell of a Selection object of the Rust bindings its core starts, which the bindings assert.
pub const SELECTION_CORE_OFFSET: usize = 24;

/// A boundary point, https://dom.spec.whatwg.org/#concept-range-bp.
pub type BoundaryPoint = (NodeRef, u32);

/// https://w3c.github.io/selection-api/#dfn-direction
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SelectionDirection {
    Forwards,
    Backwards,
    Directionless,
}

/// An exception that a method of a selection throws, which SelectionOutcome carries to the C++ callers.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SelectionException {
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

/// The exception of a method of a selection.
#[derive(Clone, Copy)]
pub enum SelectionError {
    Selection(SelectionException),
    Range(RangeException, u32),
}

pub type SelectionResult = Result<(), SelectionError>;

/// https://w3c.github.io/selection-api/#selection-interface
#[derive(Trace)]
pub struct SelectionCore {
    // https://w3c.github.io/selection-api/#dfn-empty
    // Each selection can be associated with a single range. The DOM::Range, or none.
    range: WrappableMember,

    // NB: The document that the selection is associated with.
    document: NodeMember,

    #[gc(untraced)]
    direction: Cell<SelectionDirection>,

    // NB: Which visual line the focus renders on when it sits at a soft wrap boundary, a TextAffinity. Every change of
    //     the range resets it to Downstream, and caret navigation sets it after moving.
    #[gc(untraced)]
    focus_affinity: Cell<u8>,

    // NB: The raw CSSPixels of the inline-axis coordinate that the first of a run of vertical moves chose, which the
    //     next ones keep. Every change of the range clears it.
    #[gc(untraced)]
    preferred_inline_coordinate: Cell<Option<i32>>,
}

/// The selection associated with `document`, whatever its browsing context, once C++ has made it as it initializes the
/// document.
pub(crate) fn selection_object_of(document: NodeRef) -> Option<&'static SelectionCore> {
    let cell = document.document_core().selection_cell()?;
    // SAFETY: The cell is that of a Selection object of the Rust bindings, whose core starts SELECTION_CORE_OFFSET bytes
    //         into it, and which the document keeps alive for as long as it lives.
    Some(unsafe { &*cell.as_ptr().byte_add(SELECTION_CORE_OFFSET).cast::<SelectionCore>() })
}

/// https://w3c.github.io/selection-api/#dom-document-getselection
pub(crate) fn get_selection(document: NodeRef) -> Option<&'static SelectionCore> {
    // The method must return the selection associated with this if this has an associated browsing context, and it must
    // return null otherwise.
    if !document
        .document_core()
        .has_editing_flag(DOCUMENT_EDITING_HAS_BROWSING_CONTEXT)
    {
        return None;
    }
    selection_object_of(document)
}

/// The range of the selection of `document`, if `document` has a selection and it has a range.
pub(crate) fn selection_range_of(document: NodeRef) -> Option<NonNull<RangeCell>> {
    get_selection(document)?.range()
}

/// https://dom.spec.whatwg.org/#concept-node-length
fn length(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).length()
}

/// Whether the offset is longer than the node's length.
fn is_longer_than_length(main_thread: &MainThread<'_>, offset: u32, node: NodeRef) -> bool {
    usize::try_from(offset).is_ok_and(|offset| offset > length(main_thread, node))
}

fn is_document_type(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    node.read(main_thread).node_type() == NodeType::DOCUMENT_TYPE_NODE
}

/// https://dom.spec.whatwg.org/#concept-tree-root
fn root(main_thread: &MainThread<'_>, node: NodeRef) -> NodeRef {
    NodeRef::from(node.read(main_thread).root())
}

/// https://dom.spec.whatwg.org/#concept-shadow-including-root
fn shadow_including_root(main_thread: &MainThread<'_>, node: NodeRef) -> NodeRef {
    NodeRef::from(node.read(main_thread).shadow_including_root())
}

/// https://dom.spec.whatwg.org/#concept-range-bp-position
fn position(main_thread: &MainThread<'_>, a: BoundaryPoint, b: BoundaryPoint) -> RelativeBoundaryPointPosition {
    position_of_boundary_point((a.0.read(main_thread), a.1), (b.0.read(main_thread), b.1))
}

/// The start and the end of a new range, whose start and end are (document, 0), after its start and its end are set to
/// `start` and `end` in turn, or the DOMException that setting one of them throws, with the offset that caused it.
fn new_range_points(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    start: BoundaryPoint,
    end: BoundaryPoint,
) -> Result<(BoundaryPoint, BoundaryPoint), SelectionError> {
    let document_point = (document.read(main_thread), 0);
    let start_node = start.0.read(main_thread);
    let (range_start, range_end) =
        start_and_end_after_setting(document_point, document_point, start_node, start.1, StartOrEnd::Start)
            .map_err(|exception| SelectionError::Range(exception, start.1))?;
    let end_node = end.0.read(main_thread);
    let (range_start, range_end) =
        start_and_end_after_setting(range_start, range_end, end_node, end.1, StartOrEnd::End)
            .map_err(|exception| SelectionError::Range(exception, end.1))?;
    Ok((
        (NodeRef::from(range_start.0), range_start.1),
        (NodeRef::from(range_end.0), range_end.1),
    ))
}

impl SelectionCore {
    /// The core of a new, empty selection of `document`.
    pub fn new(document: &NodeCell) -> Self {
        // SAFETY: The caller passes a live document, on the main thread.
        let main_thread = unsafe { main_thread() };
        // SAFETY: Guaranteed by the caller.
        let document = unsafe { NodeRef::from_cell(document, &main_thread) };
        Self {
            range: WrappableMember::null(),
            document: NodeMember::new(document.pointer()),
            direction: Cell::new(SelectionDirection::Directionless),
            focus_affinity: Cell::new(0),
            preferred_inline_coordinate: Cell::new(None),
        }
    }

    /// The document of the selection.
    pub fn document(&self) -> NodeRef {
        let pointer = self.document.get().expect("a selection has a document");
        // SAFETY: The selection keeps its document alive.
        unsafe { NodeRef::from_pointer(pointer) }
    }

    /// The range of the selection, if any.
    pub fn range(&self) -> Option<NonNull<RangeCell>> {
        self.range.get().map(NonNull::cast)
    }

    pub fn direction(&self) -> SelectionDirection {
        self.direction.get()
    }

    /// The TextAffinity of the focus.
    pub fn focus_affinity(&self) -> u8 {
        self.focus_affinity.get()
    }

    pub fn set_focus_affinity(&self, affinity: u8) {
        self.focus_affinity.set(affinity);
    }

    /// The preferred inline coordinate of vertical moves, as raw CSSPixels.
    pub fn preferred_inline_coordinate(&self) -> Option<i32> {
        self.preferred_inline_coordinate.get()
    }

    pub fn set_preferred_inline_coordinate(&self, coordinate: Option<i32>) {
        self.preferred_inline_coordinate.set(coordinate);
    }

    pub(crate) fn points(&self, main_thread: &MainThread<'_>) -> Option<(BoundaryPoint, BoundaryPoint)> {
        let range = self.range()?;
        // SAFETY: The selection keeps its range alive.
        let ((start_node, start_offset), (end_node, end_offset)) =
            range_boundary_points(main_thread, unsafe { range.as_ref() });
        Some((
            (NodeRef::from(start_node), start_offset),
            (NodeRef::from(end_node), end_offset),
        ))
    }

    fn start(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        self.points(main_thread).map(|(start, _)| start)
    }

    fn end(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        self.points(main_thread).map(|(_, end)| end)
    }

    /// https://w3c.github.io/selection-api/#dfn-anchor
    pub(crate) fn anchor_point(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        if self.direction.get() == SelectionDirection::Forwards {
            return self.start(main_thread);
        }
        self.end(main_thread)
    }

    /// https://w3c.github.io/selection-api/#dfn-focus
    pub(crate) fn focus_point(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        if self.direction.get() == SelectionDirection::Forwards {
            return self.end(main_thread);
        }
        self.start(main_thread)
    }

    /// https://w3c.github.io/selection-api/#dfn-empty
    pub fn is_empty(&self) -> bool {
        // Each selection can be associated with a single range.
        // When there is no range associated with the selection, the selection is empty.
        // The selection must be initially empty.
        self.range.get().is_none()
    }

    fn is_shadow_including_inclusive_ancestor_of_document(&self, node: NodeRef) -> bool {
        is_shadow_including_inclusive_descendant_of(node, self.document())
    }

    /// Sets the range of the selection to a new range whose start and end are `start` and `end`, as the methods do once
    /// they set the start and the end of their new range.
    fn set_new_range(&self, main_thread: &mut MainThread<'_>, (start, end): (BoundaryPoint, BoundaryPoint)) {
        let range = hooks::create_range(main_thread, start.0, start.1, end.0, end.1);
        self.set_range(main_thread, Some(range));
    }

    fn set_range(&self, main_thread: &mut MainThread<'_>, range: Option<NonNull<RangeCell>>) {
        let old_range = self.range();
        if old_range == range {
            return;
        }

        // SAFETY: The caller holds the live range, if any, which the selection then keeps alive.
        match range {
            Some(range) => self.range.set(range.cast()),
            None => self.range.clear(),
        }
        self.focus_affinity.set(0);
        self.preferred_inline_coordinate.set(None);

        // NB: The old range stays alive on the stack, where the conservative scan finds it.
        hooks::selection_range_changed(main_thread, self.document(), old_range, range);
    }

    pub(crate) fn is_collapsed_steps(&self, main_thread: &MainThread<'_>) -> bool {
        // The attribute must return true if and only if the anchor and focus are the same (including if both are
        // null). Otherwise it must return false.
        let (Some(anchor), Some(focus), Some((start, end))) = (
            self.anchor_point(main_thread),
            self.focus_point(main_thread),
            self.points(main_thread),
        ) else {
            return true;
        };
        anchor.0 == focus.0 && start.1 == end.1
    }

    fn add_range_steps(&self, main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) {
        // 1. If the root of the range's boundary points are not the document associated with this, abort these steps.
        // SAFETY: The caller holds the live range.
        let ((start_container, _), _) = range_boundary_points(main_thread, unsafe { range.as_ref() });
        let start_container = NodeRef::from(start_container);
        if root(main_thread, start_container) != self.document() {
            return;
        }

        // 2. If rangeCount is not 0, abort these steps.
        if !self.is_empty() {
            return;
        }

        // 3. Set this's range to range by a strong reference (not by making a copy).
        self.set_range(main_thread, Some(range));

        // AD-HOC: WPT selection/removeAllRanges.html and selection/addRange.htm expect this
        self.direction.set(SelectionDirection::Forwards);
    }

    fn remove_range_steps(&self, main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) -> bool {
        // The method must make this empty by disassociating its range if this's range is range.
        if self.range() == Some(range) {
            self.set_range(main_thread, None);
            return true;
        }

        // Otherwise, it must throw a NotFoundError.
        false
    }

    /// https://w3c.github.io/selection-api/#dom-selection-removeallranges
    pub(crate) fn remove_all_ranges(&self, main_thread: &mut MainThread<'_>) {
        // The method must make this empty by disassociating its range if this has an associated range.
        self.set_range(main_thread, None);
    }

    /// https://w3c.github.io/selection-api/#dom-selection-collapse
    pub(crate) fn collapse(
        &self,
        main_thread: &mut MainThread<'_>,
        node: Option<NodeRef>,
        offset: u32,
    ) -> SelectionResult {
        // 1. If node is null, this method must behave identically as removeAllRanges() and abort these steps.
        let Some(node) = node else {
            self.remove_all_ranges(main_thread);
            return Ok(());
        };

        // 2. If node is a DocumentType, throw an InvalidNodeTypeError exception and abort these steps.
        if is_document_type(main_thread, node) {
            return Err(SelectionError::Selection(SelectionException::CollapseDocumentType));
        }

        // 3. The method must throw an IndexSizeError exception if offset is longer than node's length and abort these
        //    steps.
        if is_longer_than_length(main_thread, offset, node) {
            return Err(SelectionError::Selection(SelectionException::CollapseOffsetOutOfRange));
        }

        // 4. If document associated with this is not a shadow-including inclusive ancestor of node, abort these steps.
        if !self.is_shadow_including_inclusive_ancestor_of_document(node) {
            return Ok(());
        }

        // 5. Otherwise, let newRange be a new range.
        // 6. Set the start the start and the end of newRange to (node, offset).
        // NB: Setting the start of a new range at (document, 0) sets its end too, as the document is before any node.
        let points = new_range_points(main_thread, self.document(), (node, offset), (node, offset))?;

        // 7. Set this's range to newRange.
        self.set_new_range(main_thread, points);
        Ok(())
    }

    /// collapseToStart() if `to_start`, otherwise collapseToEnd().
    /// https://w3c.github.io/selection-api/#dom-selection-collapsetostart
    /// https://w3c.github.io/selection-api/#dom-selection-collapsetoend
    pub(crate) fn collapse_to(&self, main_thread: &mut MainThread<'_>, to_start: bool) -> SelectionResult {
        // 1. The method must throw InvalidStateError exception if the this is empty.
        let Some((start, end)) = self.points(main_thread) else {
            return Err(SelectionError::Selection(match to_start {
                true => SelectionException::CollapseToStartOfEmpty,
                false => SelectionException::CollapseToEndOfEmpty,
            }));
        };
        let point = if to_start { start } else { end };

        // 2. Otherwise, it must create a new range
        // 3. Set the start both its start and end to the start of this's range
        let points = new_range_points(main_thread, self.document(), point, point)?;

        // 4. Then set this's range to the newly-created range.
        self.set_new_range(main_thread, points);
        Ok(())
    }

    /// https://w3c.github.io/selection-api/#dom-selection-extend
    pub(crate) fn extend(&self, main_thread: &mut MainThread<'_>, node: NodeRef, offset: u32) -> SelectionResult {
        // 1. If the document associated with this is not a shadow-including inclusive ancestor of node, abort these
        //    steps.
        if !self.is_shadow_including_inclusive_ancestor_of_document(node) {
            return Ok(());
        }

        // 2. If this is empty, throw an InvalidStateError exception and abort these steps.
        let (Some(old_anchor), Some(start)) = (self.anchor_point(main_thread), self.start(main_thread)) else {
            return Err(SelectionError::Selection(SelectionException::ExtendEmpty));
        };

        // 3. Let oldAnchor and oldFocus be the this's anchor and focus, and let newFocus be the boundary point (node,
        //    offset).
        let new_focus = (node, offset);

        // 4. Let newRange be a new range.
        let document = self.document();

        let old_anchor_and_new_focus_have_the_same_shadow_including_root =
            shadow_including_root(main_thread, old_anchor.0) == shadow_including_root(main_thread, node);

        // 5. If node's root is not the same as the this's range's root, set the start newRange's start and end to
        //    newFocus.
        let points = if root(main_thread, node) != root(main_thread, start.0)
            || !old_anchor_and_new_focus_have_the_same_shadow_including_root
        {
            new_range_points(main_thread, document, new_focus, new_focus)?
        }
        // 6. Otherwise, if oldAnchor is before or equal to newFocus, set the start newRange's start to oldAnchor, then
        //    set its end to newFocus.
        else if position(main_thread, old_anchor, new_focus) != RelativeBoundaryPointPosition::After {
            new_range_points(main_thread, document, old_anchor, new_focus)?
        }
        // 7. Otherwise, set the start newRange's start to newFocus, then set its end to oldAnchor.
        else {
            new_range_points(main_thread, document, new_focus, old_anchor)?
        };

        // NB: Setting the range lets go of the old one, which the anchor is in. The conservative scan finds the
        //     anchor's node on the stack, which keeps it alive until the direction is set, as in C++.

        // 8. Set this's range to newRange.
        self.set_new_range(main_thread, points);

        // 9. If newFocus is before oldAnchor, set this's direction to backwards. Otherwise, set it to forwards.
        if old_anchor_and_new_focus_have_the_same_shadow_including_root
            && position(main_thread, new_focus, old_anchor) == RelativeBoundaryPointPosition::Before
        {
            self.direction.set(SelectionDirection::Backwards);
        } else {
            self.direction.set(SelectionDirection::Forwards);
        }
        Ok(())
    }

    /// https://w3c.github.io/selection-api/#dom-selection-setbaseandextent
    pub(crate) fn set_base_and_extent(
        &self,
        main_thread: &mut MainThread<'_>,
        anchor: BoundaryPoint,
        focus: BoundaryPoint,
    ) -> SelectionResult {
        // 1. If anchorOffset is longer than anchorNode's length or if focusOffset is longer than focusNode's length,
        //    throw an IndexSizeError exception and abort these steps.
        if is_longer_than_length(main_thread, anchor.1, anchor.0) {
            return Err(SelectionError::Selection(SelectionException::AnchorOffsetOutOfRange));
        }
        if is_longer_than_length(main_thread, focus.1, focus.0) {
            return Err(SelectionError::Selection(SelectionException::FocusOffsetOutOfRange));
        }

        // 2. If document associated with this is not a shadow-including inclusive ancestor of anchorNode or focusNode,
        //    abort these steps.
        if !self.is_shadow_including_inclusive_ancestor_of_document(anchor.0)
            || !self.is_shadow_including_inclusive_ancestor_of_document(focus.0)
        {
            return Ok(());
        }

        // 3. Let anchor be the boundary point (anchorNode, anchorOffset) and let focus be the boundary point
        //    (focusNode, focusOffset).

        // 4. Let newRange be a new range.
        let document = self.document();

        // 5. If anchor is before focus, set the start the newRange's start to anchor and its end to focus. Otherwise,
        //    set the start them to focus and anchor respectively.
        let position_of_anchor_relative_to_focus = position(main_thread, anchor, focus);
        let points = if position_of_anchor_relative_to_focus == RelativeBoundaryPointPosition::Before {
            new_range_points(main_thread, document, anchor, focus)?
        } else {
            new_range_points(main_thread, document, focus, anchor)?
        };

        // 6. Set this's range to newRange.
        self.set_new_range(main_thread, points);

        // 7. If focus is before anchor, set this's direction to backwards. Otherwise, set it to forwards
        // NOTE: "Otherwise" can be seen as "focus is equal to or after anchor".
        if position_of_anchor_relative_to_focus == RelativeBoundaryPointPosition::After {
            self.direction.set(SelectionDirection::Backwards);
        } else {
            self.direction.set(SelectionDirection::Forwards);
        }
        Ok(())
    }

    /// https://w3c.github.io/selection-api/#dom-selection-selectallchildren
    pub(crate) fn select_all_children(&self, main_thread: &mut MainThread<'_>, node: NodeRef) -> SelectionResult {
        // 1. If node is a DocumentType, throw an InvalidNodeTypeError exception and abort these steps.
        if is_document_type(main_thread, node) {
            return Err(SelectionError::Selection(
                SelectionException::SelectAllChildrenDocumentType,
            ));
        }

        // 2. If node's root is not the document associated with this, abort these steps.
        let document = self.document();
        if root(main_thread, node) != document {
            return Ok(());
        }

        // 3. Let newRange be a new range and childCount be the number of children of node.
        let child_count = core::iter::successors(node.first_child(), |child| child.next_sibling()).count();

        // 4. Set newRange's start to (node, 0).
        // 5. Set newRange's end to (node, childCount).
        // NB: The offset is an unsigned long, as in C++.
        let points = new_range_points(main_thread, document, (node, 0), (node, child_count as u32))?;

        // 6. Set this's range to newRange.
        self.set_new_range(main_thread, points);

        // 7. Set this's direction to forwards.
        self.direction.set(SelectionDirection::Forwards);
        Ok(())
    }

    fn contains_node_steps(
        &self,
        main_thread: &MainThread<'_>,
        node: NodeRef,
        allow_partial_containment: bool,
    ) -> bool {
        // The method must return false if this is empty or if node's root is not the document associated with this.
        let Some((start, end)) = self.points(main_thread) else {
            return false;
        };
        // NB: The range's boundary points can be in a tree that's not connected to the document (for example, inside
        //     the shadow tree of a removed host). Such a range isn't comparable with a node in the document.
        let document = self.document();
        if shadow_including_root(main_thread, start.0) != document {
            return false;
        }
        if root(main_thread, node) != document {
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
        let node_length = length(main_thread, node) as u32;

        // Otherwise, if allowPartialContainment is false, the method must return true if and only if start of its
        // range is before or visually equivalent to the first boundary point in the node and end of its range is after
        // or visually equivalent to the last boundary point in the node.
        if !allow_partial_containment {
            return is_before_or_equal(position(main_thread, start, (node, 0)))
                && is_equal_or_after(position(main_thread, end, (node, node_length)));
        }

        // If allowPartialContainment is true, the method must return true if and only if start of its range is before
        // or visually equivalent to the last boundary point in the node and end of its range is after or visually
        // equivalent to the first boundary point in the node.
        is_before_or_equal(position(main_thread, start, (node, node_length)))
            && is_equal_or_after(position(main_thread, end, (node, 0)))
    }
}

// What the Rust bindings, which hold no main thread token, call on the core of a selection.
//
// # Safety
//
// Each must be called on the main thread, with the core of a live selection and live nodes and ranges.

fn node_of(main_thread: &MainThread<'_>, node: &NodeCell) -> NodeRef {
    // SAFETY: The caller passes a live node.
    unsafe { NodeRef::from_cell(node, main_thread) }
}

/// The anchor of the selection, https://w3c.github.io/selection-api/#dfn-anchor
///
/// # Safety
///
/// See above.
pub unsafe fn anchor(core: &SelectionCore) -> Option<(&NodeCell, u32)> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The selection's range keeps the node alive.
    core.anchor_point(&main_thread)
        .map(|(node, offset)| (unsafe { &*core::ptr::from_ref(node.cell()) }, offset))
}

/// The focus of the selection, https://w3c.github.io/selection-api/#dfn-focus
///
/// # Safety
///
/// See above.
pub unsafe fn focus(core: &SelectionCore) -> Option<(&NodeCell, u32)> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The selection's range keeps the node alive.
    core.focus_point(&main_thread)
        .map(|(node, offset)| (unsafe { &*core::ptr::from_ref(node.cell()) }, offset))
}

/// The text the stringifier of a selection whose range is `range` returns, where the range is not collapsed, the
/// selection is not within a text control, and the layout is up to date.
///
/// # Safety
///
/// The range must be live, and the call must be made on the main thread.
pub unsafe fn stringify_range(range: &RangeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    crate::editing::clipboard::serialize_selection_as_plain_text(&mut main_thread, range)
}

/// The document of the selection's cell, as the bindings hold it.
pub fn document_cell(core: &SelectionCore) -> NonNull<c_void> {
    NonNull::from(core.document().cell()).cast()
}

/// # Safety
///
/// See above.
pub unsafe fn is_collapsed(core: &SelectionCore) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    core.is_collapsed_steps(&main_thread)
}

/// # Safety
///
/// See above.
pub unsafe fn add_range(core: &SelectionCore, range: &RangeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    core.add_range_steps(&mut main_thread, NonNull::from(range));
}

/// Whether the range was the selection's, which removeRange() then disassociates.
///
/// # Safety
///
/// See above.
pub unsafe fn remove_range(core: &SelectionCore, range: &RangeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    core.remove_range_steps(&mut main_thread, NonNull::from(range))
}

/// # Safety
///
/// See above.
pub unsafe fn remove_all_ranges(core: &SelectionCore) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    core.remove_all_ranges(&mut main_thread);
}

/// # Safety
///
/// See above.
pub unsafe fn collapse(core: &SelectionCore, node: Option<&NodeCell>, offset: u32) -> SelectionResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let node = node.map(|node| node_of(&main_thread, node));
    core.collapse(&mut main_thread, node, offset)
}

/// collapseToStart() if `to_start`, otherwise collapseToEnd().
///
/// # Safety
///
/// See above.
pub unsafe fn collapse_to(core: &SelectionCore, to_start: bool) -> SelectionResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    core.collapse_to(&mut main_thread, to_start)
}

/// # Safety
///
/// See above.
pub unsafe fn extend(core: &SelectionCore, node: &NodeCell, offset: u32) -> SelectionResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let node = node_of(&main_thread, node);
    core.extend(&mut main_thread, node, offset)
}

/// # Safety
///
/// See above.
pub unsafe fn set_base_and_extent(
    core: &SelectionCore,
    anchor: (&NodeCell, u32),
    focus: (&NodeCell, u32),
) -> SelectionResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let anchor = (node_of(&main_thread, anchor.0), anchor.1);
    let focus = (node_of(&main_thread, focus.0), focus.1);
    core.set_base_and_extent(&mut main_thread, anchor, focus)
}

/// # Safety
///
/// See above.
pub unsafe fn select_all_children(core: &SelectionCore, node: &NodeCell) -> SelectionResult {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let node = node_of(&main_thread, node);
    core.select_all_children(&mut main_thread, node)
}

/// # Safety
///
/// See above.
pub unsafe fn contains_node(core: &SelectionCore, node: &NodeCell, allow_partial_containment: bool) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    let node = node_of(&main_thread, node);
    core.contains_node_steps(&main_thread, node, allow_partial_containment)
}

/// Whether the node of `point` is in the document tree of the selection's document, as getRangeAt() requires of the
/// anchor and the focus.
///
/// # Safety
///
/// See above.
pub unsafe fn anchor_and_focus_are_in_document_tree(core: &SelectionCore) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    let document = core.document();
    let is_in_document_tree = |point: Option<BoundaryPoint>| point.is_some_and(|(node, _)| node.document() == document);
    is_in_document_tree(core.focus_point(&main_thread)) && is_in_document_tree(core.anchor_point(&main_thread))
}

// What the editing algorithms do to the selection of a document. They call these with a selection that has a range,
// and with boundary points that were valid when computed. A change of range can run script, as it focuses the editing
// host, so a boundary point computed before an earlier change can be stale by the time it is used. The helpers answer
// whether the call threw nothing; a document without a selection is left alone, which counts as success.

/// Calls collapse(`point`) on the selection of `document`, and answers false where it throws.
pub(crate) fn collapse_selection(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (node, offset): BoundaryPoint,
) -> bool {
    get_selection(document).is_none_or(|selection| selection.collapse(main_thread, Some(node), offset).is_ok())
}

/// Calls extend(`point`) on the selection of `document`, and answers false where it throws.
pub(crate) fn extend_selection(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (node, offset): BoundaryPoint,
) -> bool {
    get_selection(document).is_none_or(|selection| selection.extend(main_thread, node, offset).is_ok())
}

/// Calls collapseToStart() on the selection of `document` if `to_start`, otherwise collapseToEnd().
pub(crate) fn collapse_selection_to(main_thread: &mut MainThread<'_>, document: NodeRef, to_start: bool) {
    if let Some(selection) = get_selection(document) {
        let _ = selection.collapse_to(main_thread, to_start);
    }
}

/// Calls selectAllChildren(`node`) on the selection of `document`.
pub(crate) fn select_all_children_of(main_thread: &mut MainThread<'_>, document: NodeRef, node: NodeRef) {
    if let Some(selection) = get_selection(document) {
        let _ = selection.select_all_children(main_thread, node);
    }
}

/// Calls removeAllRanges() on the selection of `document`.
pub(crate) fn remove_all_ranges_of(main_thread: &mut MainThread<'_>, document: NodeRef) {
    if let Some(selection) = get_selection(document) {
        selection.remove_all_ranges(main_thread);
    }
}

/// Whether the focus of the selection of `document` has a downstream affinity, which caret navigation keeps, or
/// `document` has no selection.
pub(crate) fn selection_focus_is_downstream(document: NodeRef) -> bool {
    get_selection(document).is_none_or(|selection| selection.focus_affinity() == 0)
}
