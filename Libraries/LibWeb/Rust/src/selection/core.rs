/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of a selection and the algorithms that change it, https://w3c.github.io/selection-api/#selection-interface
//!
//! A selection holds its document, its range, which is a Range of the Rust bindings, its direction, and the caret
//! state that caret navigation keeps: the affinity of its focus and the preferred inline coordinate of vertical moves.
//! The Rust bindings embed the core in the Selection object of the IDL, and the document holds that object, so the
//! editing algorithms read and change the selection of a document without leaving Rust. What
//! changing the range does to the rest of the engine, such as associating the range with the selection, invalidating
//! the painted selection and scheduling a selectionchange event, is in changes.rs.

use crate::stage::OnMainThread;
use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;

use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_core::{NodeMember, NodeType};
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::range::{
    RangeCell, RangeException, RelativeBoundaryPointPosition, StartOrEnd, position_of_boundary_point,
    range_boundary_points, set_is_associated_with_selection, set_is_composed_range_of_selection,
    start_and_end_after_setting,
};
use crate::dom::trace::{InterfaceObjectRef, WrappableMember};
use crate::editing::document_editing::host_outside_user_agent_shadow_trees;
use crate::html::text_control::selected_text_of_active_text_control;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

crate::stage::main_thread_ffi_entries!(without_host);

/// How many bytes into the cell of a Selection object of the Rust bindings its core starts, which the bindings assert.
pub const SELECTION_CORE_OFFSET: usize = 24;

/// A boundary point, https://dom.spec.whatwg.org/#concept-range-bp.
pub type BoundaryPoint = (NodeRef, u32);

/// A boundary point as the Rust bindings hold it.
pub type BoundaryPointCell<'a> = (&'a NodeCell, u32);

/// https://w3c.github.io/selection-api/#dfn-direction
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SelectionDirection {
    Forwards,
    Backwards,
    Directionless,
}

/// An exception that a method of a selection throws.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SelectionException {
    CollapseDocumentType,
    CollapseOffsetOutOfRange,
    CollapseToStartOfEmpty,
    CollapseToEndOfEmpty,
    ExtendEmpty,
    AnchorOffsetOutOfRange,
    FocusOffsetOutOfRange,
    SelectAllChildrenDocumentType,
}

/// The exception of a method of a selection.
#[derive(Clone, Copy)]
pub enum SelectionError {
    Selection(SelectionException),
    /// A method of a range threw, with its argument.
    Range(RangeException, u32),
}

pub type SelectionResult = Result<(), SelectionError>;

/// https://w3c.github.io/selection-api/#selection-interface
#[derive(Trace)]
pub struct SelectionCore {
    // https://w3c.github.io/selection-api/#dfn-empty
    // Each selection can be associated with a single range. The DOM::Range, or none.
    range: WrappableMember,

    // NB: The Range that script sees in place of the one above where that is in a shadow tree of the user agent, such as
    //     that of a form control, or none. It is collapsed in front of the host of the tree.
    range_for_script: WrappableMember,

    // NB: A Range from the anchor to the focus, or the other way around, where they are in different trees, or none.
    //     A Range that script sees can't span trees, so `range` is collapsed then, and this one says what the user
    //     selected.
    composed_range: WrappableMember,

    // NB: The document that the selection is associated with.
    document: NodeMember,

    #[gc(untraced)]
    direction: Cell<SelectionDirection>,

    // NB: Which visual line the focus renders on when it sits at a soft wrap boundary, a TEXT_AFFINITY_*. Every change of
    //     the range resets it to Downstream, and caret navigation sets it after moving.
    #[gc(untraced)]
    focus_affinity: Cell<u8>,

    // NB: The raw CSSPixels of the inline-axis coordinate that the first of a run of vertical moves chose, which the
    //     next ones keep. Every change of the range clears it.
    #[gc(untraced)]
    preferred_inline_coordinate: Cell<Option<i32>>,
}

/// The selection associated with `document`, whatever its browsing context, once the bindings made it.
pub(crate) fn selection_object_of(document: NodeRef) -> Option<&'static SelectionCore> {
    let cell = document.document_core().selection.get()?.cell();
    // SAFETY: The cell is that of a Selection object of the Rust bindings, whose core starts SELECTION_CORE_OFFSET bytes
    //         into it, and which the document keeps alive for as long as it lives.
    Some(unsafe { &*cell.as_ptr().byte_add(SELECTION_CORE_OFFSET).cast::<SelectionCore>() })
}

/// https://w3c.github.io/selection-api/#dom-document-getselection
pub(crate) fn get_selection(document: NodeRef) -> Option<&'static SelectionCore> {
    // The method must return the selection associated with this if this has an associated browsing context, and it must
    // return null otherwise.
    if !document.document_core().has_browsing_context() {
        return None;
    }
    selection_object_of(document)
}

/// Associates `selection`, a new Selection object of the Rust bindings, with `document`.
pub fn associate_with_document(cx: impl OnMainThread, document: &NodeCell, selection: InterfaceObjectRef) {
    let main_thread = MainThread::of(cx);
    node_of(&main_thread, document).document_core().selection.set(selection);
}

/// The Selection object of the Rust bindings that getSelection() of `document` returns.
/// https://w3c.github.io/selection-api/#dom-document-getselection
pub fn selection_of_document(cx: impl OnMainThread, document: &NodeCell) -> Option<InterfaceObjectRef> {
    let main_thread = MainThread::of(cx);
    let document = node_of(&main_thread, document);
    let core = document.document_core();
    core.has_browsing_context().then(|| core.selection.get()).flatten()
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

/// The range that `member`, a field of a selection, holds.
fn range_of_member(member: &WrappableMember) -> Option<&RangeCell> {
    // SAFETY: The selection keeps its ranges alive.
    member.get().map(|range| unsafe { range.cast().as_ref() })
}

fn points_of_range(main_thread: &MainThread<'_>, range: &RangeCell) -> (BoundaryPoint, BoundaryPoint) {
    let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(main_thread, range);
    (
        (NodeRef::from(start_node), start_offset),
        (NodeRef::from(end_node), end_offset),
    )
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

/// The point in front of the host of the shadow trees of the user agent that `point` is in, or none if it is in none.
fn point_in_front_of_user_agent_shadow_host(
    main_thread: &MainThread<'_>,
    (node, _): BoundaryPoint,
) -> Option<BoundaryPoint> {
    let host = host_outside_user_agent_shadow_trees(node);
    if host == node {
        return None;
    }
    Some((host.parent()?, host.read(main_thread).index() as u32))
}

/// The range that script sees where the range of a selection starts at `start`, or none if it sees that one.
fn create_range_for_script(main_thread: &mut MainThread<'_>, start: BoundaryPoint) -> Option<NonNull<RangeCell>> {
    let (node, offset) = point_in_front_of_user_agent_shadow_host(main_thread, start)?;
    Some(hooks::create_range(main_thread, node, offset, node, offset))
}

impl SelectionCore {
    /// The core of a new, empty selection of `document`.
    pub fn new(document: &NodeCell) -> Self {
        // SAFETY: The caller passes a live document, on the main thread.
        let (_, document) = unsafe { main_thread_and_node(document) };
        Self {
            range: WrappableMember::null(),
            range_for_script: WrappableMember::null(),
            composed_range: WrappableMember::null(),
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

    /// The range of the selection as script sees it, if any, which is another one where the user selected something in a
    /// shadow tree of the user agent.
    pub fn range_for_script(&self) -> Option<NonNull<RangeCell>> {
        self.range_for_script
            .get()
            .map_or_else(|| self.range(), |range| Some(range.cast()))
    }

    pub fn direction(&self) -> SelectionDirection {
        self.direction.get()
    }

    /// The TEXT_AFFINITY_* of the focus.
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
        range_of_member(&self.range).map(|range| points_of_range(main_thread, range))
    }

    /// The start and end of what the user selected, which can be in different trees, where points() is collapsed.
    pub(crate) fn composed_points(&self, main_thread: &MainThread<'_>) -> Option<(BoundaryPoint, BoundaryPoint)> {
        range_of_member(&self.composed_range)
            .or_else(|| range_of_member(&self.range))
            .map(|range| points_of_range(main_thread, range))
    }

    pub(crate) fn composed_anchor_point(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        let (start, end) = self.composed_points(main_thread)?;
        Some(match self.direction.get() {
            SelectionDirection::Forwards => start,
            _ => end,
        })
    }

    pub(crate) fn composed_focus_point(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        let (start, end) = self.composed_points(main_thread)?;
        Some(match self.direction.get() {
            SelectionDirection::Forwards => end,
            _ => start,
        })
    }

    /// Whether the user selected nothing.
    pub(crate) fn is_composed_collapsed(&self, main_thread: &MainThread<'_>) -> bool {
        self.composed_points(main_thread)
            .is_none_or(|(start, end)| start == end)
    }

    /// Has the anchor and the focus stay as they are where the start and the end of what the user selected are swapped.
    pub(crate) fn reverse_direction(&self) {
        self.direction.set(match self.direction.get() {
            SelectionDirection::Forwards => SelectionDirection::Backwards,
            _ => SelectionDirection::Forwards,
        });
    }

    /// The range that holds what the user selected, where its start and end are in different trees.
    pub(crate) fn composed_range(&self) -> Option<&RangeCell> {
        range_of_member(&self.composed_range)
    }

    /// Has the selection be what the range that script sees holds.
    pub(crate) fn follow_range_for_script(&self) {
        self.forget_composed_range();
        if let Some(range_for_script) = self.range_for_script.get() {
            if let Some(range) = range_of_member(&self.range) {
                set_is_associated_with_selection(range, false);
            }
            self.range.set(range_for_script);
            self.range_for_script.clear();
        }
    }

    fn forget_composed_range(&self) {
        if let Some(range) = range_of_member(&self.composed_range) {
            set_is_composed_range_of_selection(range, false);
            self.composed_range.clear();
        }
    }

    fn set_range_for_script(&self, range: Option<NonNull<RangeCell>>) {
        if let Some(old_range) = range_of_member(&self.range_for_script) {
            set_is_associated_with_selection(old_range, false);
        }
        match range {
            Some(range) => self.range_for_script.set(range.cast()),
            None => self.range_for_script.clear(),
        }
        if let Some(range) = range_of_member(&self.range_for_script) {
            set_is_associated_with_selection(range, true);
        }
    }

    /// The start and the end of range_for_script().
    fn points_for_script(&self, main_thread: &MainThread<'_>) -> Option<(BoundaryPoint, BoundaryPoint)> {
        range_of_member(&self.range_for_script)
            .or_else(|| range_of_member(&self.range))
            .map(|range| points_of_range(main_thread, range))
    }

    fn anchor_point_for_script(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        let (start, end) = self.points_for_script(main_thread)?;
        Some(match self.direction.get() {
            SelectionDirection::Forwards => start,
            _ => end,
        })
    }

    fn focus_point_for_script(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        let (start, end) = self.points_for_script(main_thread)?;
        Some(match self.direction.get() {
            SelectionDirection::Forwards => end,
            _ => start,
        })
    }

    /// The anchor of what the user selected, or the point in front of the element in whose shadow tree of the user agent
    /// it is.
    fn composed_anchor_point_for_script(&self, main_thread: &MainThread<'_>) -> Option<BoundaryPoint> {
        if self.composed_range().is_none() {
            return self.anchor_point_for_script(main_thread);
        }
        let anchor = self.composed_anchor_point(main_thread)?;
        Some(point_in_front_of_user_agent_shadow_host(main_thread, anchor).unwrap_or(anchor))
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
    fn set_new_range(&self, main_thread: &mut MayRunScript<'_>, (start, end): (BoundaryPoint, BoundaryPoint)) {
        // NB: The ranges stay alive on the stack, where the conservative scan finds them.
        let range = hooks::create_range(main_thread, start.0, start.1, end.0, end.1);
        let range_for_script = create_range_for_script(main_thread, start);
        self.set_range(main_thread, Some(range), range_for_script, None);
    }

    /// As set_new_range(), for a selection of `start` to `end`, which are in the same shadow-including tree.
    fn set_new_range_between(
        &self,
        main_thread: &mut MayRunScript<'_>,
        points: (BoundaryPoint, BoundaryPoint),
        (start, end): (BoundaryPoint, BoundaryPoint),
    ) {
        if root(main_thread, start.0) == root(main_thread, end.0) {
            self.set_new_range(main_thread, points);
            return;
        }
        let (range_start, range_end) = points;
        // NB: As in set_new_range().
        let range = hooks::create_range(main_thread, range_start.0, range_start.1, range_end.0, range_end.1);
        let range_for_script = create_range_for_script(main_thread, range_start);
        let composed_range = hooks::create_range(main_thread, start.0, start.1, end.0, end.1);
        self.set_range(main_thread, Some(range), range_for_script, Some(composed_range));
    }

    fn set_range(
        &self,
        main_thread: &mut MayRunScript<'_>,
        range: Option<NonNull<RangeCell>>,
        range_for_script: Option<NonNull<RangeCell>>,
        composed_range: Option<NonNull<RangeCell>>,
    ) {
        let old_range = self.range();
        if old_range == range {
            return;
        }
        let old_points = self.composed_points(main_thread);
        self.forget_composed_range();

        // SAFETY: The caller holds the live range, if any, which the selection then keeps alive.
        match range {
            Some(range) => self.range.set(range.cast()),
            None => self.range.clear(),
        }
        self.set_range_for_script(range_for_script);
        if let Some(composed_range) = composed_range {
            self.composed_range.set(composed_range.cast());
        }
        if let Some(composed_range) = range_of_member(&self.composed_range) {
            set_is_composed_range_of_selection(composed_range, true);
        }
        self.focus_affinity.set(0);
        self.preferred_inline_coordinate.set(None);

        // NB: The old range stays alive on the stack, where the conservative scan finds it.
        // SAFETY: See above.
        unsafe { super::changes::selection_range_changed(main_thread, self.document(), old_range, range) };

        crate::dom::element_visibility::update_relevance_to_the_user_of_selection(
            main_thread,
            self.document(),
            old_points,
        );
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

    fn add_range_steps(&self, main_thread: &mut MayRunScript<'_>, range: NonNull<RangeCell>) {
        // 1. If the root of the range's boundary points are not the document associated with this, abort these steps.
        // SAFETY: The caller holds the live range.
        let ((start_container, _), _) = range_boundary_points(main_thread, unsafe { range.as_ref() });
        // INTEROP: A range in a shadow tree of the document is added too, as collapse() and setBaseAndExtent() take nodes
        //          in one.
        if !self.is_shadow_including_inclusive_ancestor_of_document(NodeRef::from(start_container)) {
            return;
        }

        // 2. If rangeCount is not 0, abort these steps.
        if !self.is_empty() {
            return;
        }

        // 3. Set this's range to range by a strong reference (not by making a copy).
        self.set_range(main_thread, Some(range), None, None);

        // AD-HOC: WPT selection/removeAllRanges.html and selection/addRange.htm expect this
        self.direction.set(SelectionDirection::Forwards);
    }

    fn remove_range_steps(&self, main_thread: &mut MayRunScript<'_>, range: NonNull<RangeCell>) -> bool {
        // The method must make this empty by disassociating its range if this's range is range.
        if self.range_for_script() == Some(range) {
            self.set_range(main_thread, None, None, None);
            return true;
        }

        // Otherwise, it must throw a NotFoundError.
        false
    }

    /// https://w3c.github.io/selection-api/#dom-selection-removeallranges
    pub(crate) fn remove_all_ranges(&self, main_thread: &mut MayRunScript<'_>) {
        // The method must make this empty by disassociating its range if this has an associated range.
        self.set_range(main_thread, None, None, None);
    }

    /// The start and the end of the static range that getComposedRanges() returns, or none where it returns an empty
    /// array.
    /// https://w3c.github.io/selection-api/#dom-selection-getcomposedranges
    fn composed_range_points(
        &self,
        main_thread: &MainThread<'_>,
        shadow_roots: &[NodeRef],
    ) -> Option<(BoundaryPoint, BoundaryPoint)> {
        let shadow_root_to_leave = |node: NodeRef| {
            let root = node.root();
            let may_stay_in_tree = !root.is_shadow_root()
                || shadow_roots
                    .iter()
                    .any(|&shadow_root| is_shadow_including_inclusive_descendant_of(shadow_root, root));
            (!may_stay_in_tree).then_some(root)
        };

        // 1. If this is empty, return an empty array.
        // 2. Otherwise, let startNode be start node of the range associated with this, and let startOffset be start
        //    offset of the range.
        // 4. Let endNode be end node of the range associated with this, and let endOffset be end offset of the range.
        // NB: The range is collapsed where the anchor and focus are in different trees, which this method is to tell.
        let ((mut start_node, mut start_offset), (mut end_node, mut end_offset)) = self.composed_points(main_thread)?;

        // 3. While startNode is a node, startNode's root is a shadow root, and startNode's root is not a
        //    shadow-including inclusive ancestor of any of options["shadowRoots"], repeat these steps:
        while let Some(shadow_root) = shadow_root_to_leave(start_node) {
            // 1. Set startOffset to index of startNode's root's host.
            // NB: A shadow tree of the user agent that its host dropped leaves no node for the static range to start in.
            let host = shadow_root.host()?;
            start_offset = host.read(main_thread).index() as u32;

            // 2. Set startNode to startNode's root's host's parent.
            // NB: A host without a parent leaves no node for the static range to start or end in.
            start_node = host.parent()?;
        }

        // 5. While endNode is a node, endNode's root is a shadow root, and endNode's root is not a shadow-including
        //    inclusive ancestor of any of options["shadowRoots"], repeat these steps:
        while let Some(shadow_root) = shadow_root_to_leave(end_node) {
            // 1. Set endOffset to index of endNode's root's host plus 1.
            let host = shadow_root.host()?;
            end_offset = host.read(main_thread).index() as u32 + 1;

            // 2. Set endNode to endNode's root's host's parent.
            end_node = host.parent()?;
        }

        // 6. Return an array consisting of new StaticRange whose start node is startNode, start offset is startOffset,
        //    end node is endNode, and end offset is endOffset.
        Some(((start_node, start_offset), (end_node, end_offset)))
    }

    /// https://w3c.github.io/selection-api/#dom-selection-collapse
    pub(crate) fn collapse(
        &self,
        main_thread: &mut MayRunScript<'_>,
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
    pub(crate) fn collapse_to(&self, main_thread: &mut MayRunScript<'_>, to_start: bool) -> SelectionResult {
        let old_points = self.points(main_thread);
        self.collapse_to_start_or_end_of(main_thread, old_points, to_start)
    }

    /// As collapseToStart() and collapseToEnd(), for a selection whose start and end are `old_points`, or none where it
    /// is empty.
    fn collapse_to_start_or_end_of(
        &self,
        main_thread: &mut MayRunScript<'_>,
        old_points: Option<(BoundaryPoint, BoundaryPoint)>,
        to_start: bool,
    ) -> SelectionResult {
        // 1. The method must throw InvalidStateError exception if the this is empty.
        let Some((start, end)) = old_points else {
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
    pub(crate) fn extend(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef, offset: u32) -> SelectionResult {
        let anchor = self.composed_anchor_point(main_thread);
        self.extend_from(main_thread, anchor, node, offset)
    }

    /// As extend(), for a selection whose anchor is `old_anchor`, or none where it is empty.
    fn extend_from(
        &self,
        main_thread: &mut MayRunScript<'_>,
        old_anchor: Option<BoundaryPoint>,
        node: NodeRef,
        offset: u32,
    ) -> SelectionResult {
        // 1. If the document associated with this is not a shadow-including inclusive ancestor of node, abort these
        //    steps.
        if !self.is_shadow_including_inclusive_ancestor_of_document(node) {
            return Ok(());
        }

        // 2. If this is empty, throw an InvalidStateError exception and abort these steps.
        let Some(old_anchor) = old_anchor else {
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
        // NB: The range is collapsed where the anchor and focus were in different trees, so this asks for the root of
        //     the anchor.
        let points = if root(main_thread, node) != root(main_thread, old_anchor.0)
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

        let new_focus_is_before_old_anchor = old_anchor_and_new_focus_have_the_same_shadow_including_root
            && position(main_thread, new_focus, old_anchor) == RelativeBoundaryPointPosition::Before;

        // 8. Set this's range to newRange.
        if !old_anchor_and_new_focus_have_the_same_shadow_including_root {
            self.set_new_range(main_thread, points);
        } else if new_focus_is_before_old_anchor {
            self.set_new_range_between(main_thread, points, (new_focus, old_anchor));
        } else {
            self.set_new_range_between(main_thread, points, (old_anchor, new_focus));
        }

        // 9. If newFocus is before oldAnchor, set this's direction to backwards. Otherwise, set it to forwards.
        if new_focus_is_before_old_anchor {
            self.direction.set(SelectionDirection::Backwards);
        } else {
            self.direction.set(SelectionDirection::Forwards);
        }
        Ok(())
    }

    /// https://w3c.github.io/selection-api/#dom-selection-setbaseandextent
    pub(crate) fn set_base_and_extent(
        &self,
        main_thread: &mut MayRunScript<'_>,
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
        let (start, end) = if position_of_anchor_relative_to_focus == RelativeBoundaryPointPosition::Before {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        let points = new_range_points(main_thread, document, start, end)?;

        // 6. Set this's range to newRange.
        self.set_new_range_between(main_thread, points, (start, end));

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
    pub(crate) fn select_all_children(&self, main_thread: &mut MayRunScript<'_>, node: NodeRef) -> SelectionResult {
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
        let child_count = node.children().count();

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

    pub(crate) fn contains_node_steps(
        &self,
        main_thread: &MainThread<'_>,
        node: NodeRef,
        allow_partial_containment: bool,
    ) -> bool {
        // The method must return false if this is empty or if node's root is not the document associated with this.
        let Some((start, end)) = self.points_for_script(main_thread) else {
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

// What the Rust bindings call on the core of a selection, with the proof that they run on the main thread.
//
// # Safety
//
// Each unsafe one must be called with the core of a live selection and live nodes and ranges.

fn node_of(main_thread: &MainThread<'_>, node: &NodeCell) -> NodeRef {
    NodeRef::from_cell(node, main_thread)
}

/// The anchor of the selection, as script sees it, https://w3c.github.io/selection-api/#dfn-anchor
///
/// # Safety
///
/// See above.
pub unsafe fn anchor(cx: impl OnMainThread, core: &SelectionCore) -> Option<(&NodeCell, u32)> {
    let anchor = core.anchor_point_for_script(&MainThread::of(cx));
    anchor.map(|(node, offset)| (unsafe { &*core::ptr::from_ref(node.cell()) }, offset))
}

/// The focus of the selection, as script sees it, https://w3c.github.io/selection-api/#dfn-focus
///
/// # Safety
///
/// See above.
pub unsafe fn focus(cx: impl OnMainThread, core: &SelectionCore) -> Option<(&NodeCell, u32)> {
    let focus = core.focus_point_for_script(&MainThread::of(cx));
    focus.map(|(node, offset)| (unsafe { &*core::ptr::from_ref(node.cell()) }, offset))
}

/// The start and the end of the static range that getComposedRanges() returns, or none where it returns an empty array.
/// https://w3c.github.io/selection-api/#dom-selection-getcomposedranges
///
/// # Safety
///
/// See above.
pub unsafe fn composed_range_points<'a>(
    cx: impl OnMainThread,
    core: &'a SelectionCore,
    shadow_roots: &[&NodeCell],
) -> Option<(BoundaryPointCell<'a>, BoundaryPointCell<'a>)> {
    let main_thread = MainThread::of(cx);
    let shadow_roots: Vec<_> = shadow_roots
        .iter()
        .map(|shadow_root| node_of(&main_thread, shadow_root))
        .collect();
    let (start, end) = core.composed_range_points(&main_thread, &shadow_roots)?;
    let into_cell = |(node, offset): BoundaryPoint| (unsafe { &*core::ptr::from_ref(node.cell()) }, offset);
    Some((into_cell(start), into_cell(end)))
}

/// https://w3c.github.io/selection-api/#dom-selection-stringifier
pub fn stringify(cx: impl OnMainThread, core: &SelectionCore) -> ak::Utf16String {
    selected_string(&mut MayRunScript::of(cx), core)
}

/// See [`stringify`].
pub(crate) fn selected_string(main_thread: &mut MayRunScript<'_>, core: &SelectionCore) -> ak::Utf16String {
    let document = core.document();
    // If the selection is within a textarea or input element, it must return the selected substring in its value.
    if let Some(text) = selected_text_of_active_text_control(main_thread, document) {
        return text;
    }
    let Some(range) = range_of_member(&core.range) else {
        return ak::Utf16String::default();
    };
    if core.is_collapsed_steps(main_thread) {
        return ak::Utf16String::default();
    }
    update_layout(main_thread, document, UpdateLayoutReason::NavigableSelectedText);
    crate::editing::clipboard::serialize_selection_as_plain_text(main_thread, range)
}

/// The document of the selection's cell, as the bindings hold it.
pub fn document_cell(core: &SelectionCore) -> NonNull<c_void> {
    NonNull::from(core.document().cell()).cast()
}

/// Whether the selection is collapsed, as script sees it.
pub fn is_collapsed(cx: impl OnMainThread, core: &SelectionCore) -> bool {
    core.points_for_script(&MainThread::of(cx))
        .is_none_or(|(start, end)| start == end)
}

pub fn add_range(cx: impl OnMainThread, core: &SelectionCore, range: &RangeCell) {
    let mut main_thread = MayRunScript::of(cx);
    core.add_range_steps(&mut main_thread, NonNull::from(range));
}

/// Whether the range was the selection's, which removeRange() then disassociates.
pub fn remove_range(cx: impl OnMainThread, core: &SelectionCore, range: &RangeCell) -> bool {
    let mut main_thread = MayRunScript::of(cx);
    core.remove_range_steps(&mut main_thread, NonNull::from(range))
}

pub fn remove_all_ranges(cx: impl OnMainThread, core: &SelectionCore) {
    let mut main_thread = MayRunScript::of(cx);
    core.remove_all_ranges(&mut main_thread);
}

pub fn collapse(cx: impl OnMainThread, core: &SelectionCore, node: Option<&NodeCell>, offset: u32) -> SelectionResult {
    let mut main_thread = MayRunScript::of(cx);
    let node = node.map(|node| node_of(&main_thread, node));
    core.collapse(&mut main_thread, node, offset)
}

/// collapseToStart() if `to_start`, otherwise collapseToEnd().
pub fn collapse_to(cx: impl OnMainThread, core: &SelectionCore, to_start: bool) -> SelectionResult {
    let mut main_thread = MayRunScript::of(cx);
    let points = core.points_for_script(&main_thread);
    core.collapse_to_start_or_end_of(&mut main_thread, points, to_start)
}

pub fn extend(cx: impl OnMainThread, core: &SelectionCore, node: &NodeCell, offset: u32) -> SelectionResult {
    let mut main_thread = MayRunScript::of(cx);
    let node = node_of(&main_thread, node);
    let anchor = core.composed_anchor_point_for_script(&main_thread);
    core.extend_from(&mut main_thread, anchor, node, offset)
}

pub fn set_base_and_extent(
    cx: impl OnMainThread,
    core: &SelectionCore,
    anchor: (&NodeCell, u32),
    focus: (&NodeCell, u32),
) -> SelectionResult {
    let mut main_thread = MayRunScript::of(cx);
    let anchor = (node_of(&main_thread, anchor.0), anchor.1);
    let focus = (node_of(&main_thread, focus.0), focus.1);
    core.set_base_and_extent(&mut main_thread, anchor, focus)
}

pub fn select_all_children(cx: impl OnMainThread, core: &SelectionCore, node: &NodeCell) -> SelectionResult {
    let mut main_thread = MayRunScript::of(cx);
    let node = node_of(&main_thread, node);
    core.select_all_children(&mut main_thread, node)
}

pub fn contains_node(
    cx: impl OnMainThread,
    core: &SelectionCore,
    node: &NodeCell,
    allow_partial_containment: bool,
) -> bool {
    let main_thread = MainThread::of(cx);
    let node = node_of(&main_thread, node);
    core.contains_node_steps(&main_thread, node, allow_partial_containment)
}

/// Whether the node of `point` is in the document tree of the selection's document, as getRangeAt() requires of the
/// anchor and the focus.
pub fn anchor_and_focus_are_in_document_tree(cx: impl OnMainThread, core: &SelectionCore) -> bool {
    let main_thread = MainThread::of(cx);
    let document = core.document();
    let is_in_document_tree = |point: Option<BoundaryPoint>| point.is_some_and(|(node, _)| node.document() == document);
    is_in_document_tree(core.focus_point_for_script(&main_thread))
        && is_in_document_tree(core.anchor_point_for_script(&main_thread))
}

// What the editing algorithms do to the selection of a document. They call these with a selection that has a range,
// and with boundary points that were valid when computed. A change of range can run script, as it focuses the editing
// host, so a boundary point computed before an earlier change can be stale by the time it is used. The helpers answer
// whether the call threw nothing; a document without a selection is left alone, which counts as success.

/// Calls collapse(`point`) on the selection of `document`, and answers false where it throws.
pub(crate) fn collapse_selection(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    (node, offset): BoundaryPoint,
) -> bool {
    get_selection(document).is_none_or(|selection| selection.collapse(main_thread, Some(node), offset).is_ok())
}

/// Calls extend(`point`) on the selection of `document`, and answers false where it throws.
pub(crate) fn extend_selection(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    (node, offset): BoundaryPoint,
) -> bool {
    get_selection(document).is_none_or(|selection| selection.extend(main_thread, node, offset).is_ok())
}

/// Calls collapseToStart() on the selection of `document` if `to_start`, otherwise collapseToEnd().
pub(crate) fn collapse_selection_to(main_thread: &mut MayRunScript<'_>, document: NodeRef, to_start: bool) {
    if let Some(selection) = get_selection(document) {
        let _ = selection.collapse_to(main_thread, to_start);
    }
}

/// Calls selectAllChildren(`node`) on the selection of `document`.
pub(crate) fn select_all_children_of(main_thread: &mut MayRunScript<'_>, document: NodeRef, node: NodeRef) {
    if let Some(selection) = get_selection(document) {
        let _ = selection.select_all_children(main_thread, node);
    }
}

/// Calls removeAllRanges() on the selection of `document`.
pub(crate) fn remove_all_ranges_of(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if let Some(selection) = get_selection(document) {
        selection.remove_all_ranges(main_thread);
    }
}

/// Whether the focus of the selection of `document` has a downstream affinity, which caret navigation keeps, or
/// `document` has no selection.
pub(crate) fn selection_focus_is_downstream(document: NodeRef) -> bool {
    get_selection(document).is_none_or(|selection| selection.focus_affinity() == 0)
}
