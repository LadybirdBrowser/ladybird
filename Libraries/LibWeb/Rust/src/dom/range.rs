/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Boundary points and live ranges: the boundary points of a range, which the Rust bindings embed in the objects of
//! AbstractRange, Range and StaticRange, how boundary points compare, and the steps of tree and data mutation that keep
//! live ranges where they were.
//! https://dom.spec.whatwg.org/#ranges

use crate::stage::OnMainThread;
use core::cell::Cell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::mem::offset_of;
use core::ptr::NonNull;

use libgc_api::{ForeignCellRoot, Trace};
use smallvec::SmallVec;

use super::character_data::substring_of_data;
use super::direct_getters::{Field, FieldKind, member};
use super::document_highlights::highlighted_range_changed;
use super::node::Node;
use super::node::NodeCell;
use super::node_core::NodeMember;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::pre_insert::{is_character_data, is_text};
use super::queries::{ConcatenatedUnits, is_shadow_including_inclusive_descendant_of};
use super::strings::units_slice;
use super::weak_cells::WeakCoreListField;
use crate::selection::changes;
use crate::selection::core::selection_object_of;
use crate::stage::MainThread;

/// How many bytes into the cell of a range object of the Rust bindings its core starts, which the bindings assert.
pub const RANGE_CORE_OFFSET: usize = 24;

/// A mutation set the start or end, which live_range_boundary_points_set() is yet to handle.
const RANGE_BOUNDARY_POINT_SET_BY_MUTATION: u8 = 1 << 0;
/// The core is the start of a LiveRangeCore.
/// https://dom.spec.whatwg.org/#concept-live-range
pub const RANGE_IS_LIVE: u8 = 1 << 1;
/// https://w3c.github.io/selection-api/#dfn-selection
const RANGE_IS_ASSOCIATED_WITH_SELECTION: u8 = 1 << 2;

/// https://dom.spec.whatwg.org/#concept-range
#[derive(Trace)]
#[repr(C)]
pub struct RangeCore {
    /// https://dom.spec.whatwg.org/#concept-range-start-node
    start_container: NodeMember,
    /// https://dom.spec.whatwg.org/#concept-range-start-offset
    start_offset: Cell<u32>,
    /// https://dom.spec.whatwg.org/#concept-range-end-node
    end_container: NodeMember,
    /// https://dom.spec.whatwg.org/#concept-range-end-offset
    end_offset: Cell<u32>,
    /// The RANGE_* flags.
    flags: Cell<u8>,
}

impl RangeCore {
    pub const START_CONTAINER_GETTER: Field = member(offset_of!(RangeCore, start_container));
    pub const START_OFFSET_GETTER: Field = Field::new(offset_of!(RangeCore, start_offset), FieldKind::Uint32);
    pub const END_CONTAINER_GETTER: Field = member(offset_of!(RangeCore, end_container));
    pub const END_OFFSET_GETTER: Field = Field::new(offset_of!(RangeCore, end_offset), FieldKind::Uint32);

    fn new(start: (NodePointer, u32), end: (NodePointer, u32), flags: u8) -> Self {
        Self {
            start_container: NodeMember::new(start.0),
            start_offset: Cell::new(start.1),
            end_container: NodeMember::new(end.0),
            end_offset: Cell::new(end.1),
            flags: Cell::new(flags),
        }
    }

    #[inline(always)]
    fn has_flag(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    #[inline(always)]
    fn set_flag(&self, flag: u8, value: bool) {
        self.flags.set(match value {
            true => self.flags.get() | flag,
            false => self.flags.get() & !flag,
        });
    }

    #[inline(always)]
    pub(super) fn start_container(&self) -> NodePointer {
        self.start_container.get().expect("a range has a start node")
    }

    #[inline(always)]
    pub(super) fn end_container(&self) -> NodePointer {
        self.end_container.get().expect("a range has an end node")
    }

    /// https://dom.spec.whatwg.org/#concept-range-start
    #[inline(always)]
    fn start<'a>(&self, main_thread: &'a MainThread<'_>) -> (Node<'a>, u32) {
        // SAFETY: A range keeps its start node alive.
        let node = unsafe { Node::from_pointer(self.start_container(), main_thread) };
        (node, self.start_offset.get())
    }

    /// https://dom.spec.whatwg.org/#concept-range-end
    #[inline(always)]
    fn end<'a>(&self, main_thread: &'a MainThread<'_>) -> (Node<'a>, u32) {
        // SAFETY: A range keeps its end node alive.
        let node = unsafe { Node::from_pointer(self.end_container(), main_thread) };
        (node, self.end_offset.get())
    }

    #[inline(always)]
    pub(super) fn start_offset(&self) -> u32 {
        self.start_offset.get()
    }

    #[inline(always)]
    pub(super) fn end_offset(&self) -> u32 {
        self.end_offset.get()
    }

    #[inline(always)]
    pub(super) fn set_start(&self, node: NodePointer, offset: u32) {
        self.start_container.set(Some(node));
        self.start_offset.set(offset);
    }

    #[inline(always)]
    pub(super) fn set_end(&self, node: NodePointer, offset: u32) {
        self.end_container.set(Some(node));
        self.end_offset.set(offset);
    }

    #[inline(always)]
    fn mark_boundary_point_set_by_mutation(&self) {
        self.set_flag(RANGE_BOUNDARY_POINT_SET_BY_MUTATION, true);
    }

    /// https://dom.spec.whatwg.org/#concept-range-root
    #[inline(always)]
    fn root(&self, main_thread: &MainThread<'_>) -> NodePointer {
        // The root of a live range is the root of its start node.
        self.start(main_thread).0.root().pointer()
    }
}

/// https://dom.spec.whatwg.org/#concept-live-range
#[derive(Trace)]
#[repr(C)]
pub struct LiveRangeCore {
    range: RangeCore,
    /// The node document of the start node.
    owner_document: NodeMember,
}

impl LiveRangeCore {
    #[inline(always)]
    pub fn range(&self) -> &RangeCore {
        &self.range
    }

    fn owner_document(&self) -> NodeRef {
        let document = self.owner_document.get().expect("a live range has an owner document");
        // SAFETY: The range keeps the document alive.
        unsafe { NodeRef::from_pointer(document) }
    }

    fn start_node_document(&self) -> NodeRef {
        // SAFETY: A range keeps its start node alive.
        unsafe { NodeRef::from_pointer(self.range.start_container()) }.document()
    }
}

/// The cell of a range, which C++ sees as a DOM::AbstractRange.
#[repr(C)]
pub struct RangeCell {
    // NB: The cell's state changes behind shared references to it.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: The bindings own the cell, which stays on the main thread.
    _owned_by_bindings: PhantomData<(*mut u8, PhantomPinned)>,
}

impl RangeCell {
    #[inline(always)]
    pub fn core(&self) -> &RangeCore {
        // SAFETY: Every range embeds its core RANGE_CORE_OFFSET bytes into its cell, which the bindings assert.
        unsafe { &*(self as *const Self).byte_add(RANGE_CORE_OFFSET).cast::<RangeCore>() }
    }

    fn live_core(&self) -> &LiveRangeCore {
        let core = self.core();
        assert!(core.has_flag(RANGE_IS_LIVE), "the range is a live range");
        // SAFETY: The core of a live range is the start of a LiveRangeCore, in the same cell.
        unsafe {
            &*(self as *const Self)
                .byte_add(RANGE_CORE_OFFSET)
                .cast::<LiveRangeCore>()
        }
    }
}

pub fn new_static_range_core(cx: impl OnMainThread, start: (&NodeCell, u32), end: (&NodeCell, u32)) -> RangeCore {
    let main_thread = MainThread::of(cx);
    // SAFETY: The nodes are live, and nothing changes the DOM while the token is borrowed.
    let (start_node, end_node) = unsafe {
        (
            Node::from_cell(start.0, &main_thread),
            Node::from_cell(end.0, &main_thread),
        )
    };
    RangeCore::new((start_node.pointer(), start.1), (end_node.pointer(), end.1), 0)
}

/// The caller passes the core to register_live_range() once the object that holds it is allocated.
pub fn new_live_range_core(cx: impl OnMainThread, start: (&NodeCell, u32), end: (&NodeCell, u32)) -> LiveRangeCore {
    let main_thread = MainThread::of(cx);
    // SAFETY: The nodes are live, and nothing changes the DOM while the token is borrowed.
    let (start_node, end_node) = unsafe {
        (
            Node::from_cell(start.0, &main_thread),
            Node::from_cell(end.0, &main_thread),
        )
    };
    assert!(start.1 as usize <= start_node.length());
    assert!(end.1 as usize <= end_node.length());
    LiveRangeCore {
        range: RangeCore::new(
            (start_node.pointer(), start.1),
            (end_node.pointer(), end.1),
            RANGE_IS_LIVE,
        ),
        owner_document: NodeMember::new(NodeRef::from(start_node).document().pointer()),
    }
}

/// # Safety
///
/// `cell` must be the start of a live cell that holds `core`, and the call must be made on the main thread.
pub unsafe fn register_live_range(cell: NonNull<c_void>, core: &LiveRangeCore) {
    // SAFETY: Nothing reads the set while the main thread runs this, and the cell holds the core.
    unsafe {
        core.owner_document()
            .document_core()
            .live_ranges()
            .add(cell, NonNull::from(core).cast());
    }
}

/// A field that holds a live range, or null, laid out as C++'s GC::Member<DOM::Range>, which is what C++ sees it as.
#[repr(transparent)]
#[derive(Trace)]
pub struct RangeMember(crate::dom::trace::WrappableMember);

impl RangeMember {
    pub(crate) const fn null() -> Self {
        Self(crate::dom::trace::WrappableMember::null())
    }

    pub(crate) fn get(&self) -> Option<NonNull<RangeCell>> {
        self.0.get().map(NonNull::cast)
    }

    /// Stores `range`, or null, through the write barrier hook.
    pub(crate) fn set(&self, range: Option<NonNull<RangeCell>>) {
        match range {
            Some(range) => self.0.set(range.cast()),
            None => self.0.clear(),
        }
    }
}

/// An AbstractRange that whoever lends the reference keeps alive.
pub struct AbstractRangeRef(NonNull<RangeCell>);

impl AbstractRangeRef {
    /// # Safety
    ///
    /// The range must be live for as long as the reference is.
    pub unsafe fn new(range: NonNull<RangeCell>) -> Self {
        Self(range)
    }

    #[inline(always)]
    pub(crate) fn cell(&self) -> &RangeCell {
        // SAFETY: The range is live, see new().
        unsafe { self.0.as_ref() }
    }
}

/// The start and the end of `range`.
pub(crate) fn range_boundary_points<'a>(
    main_thread: &'a MainThread<'_>,
    range: &RangeCell,
) -> ((Node<'a>, u32), (Node<'a>, u32)) {
    let core = range.core();
    (core.start(main_thread), core.end(main_thread))
}

/// Whether `range` is a live range, rather than a StaticRange.
pub(super) fn range_is_live(range: &RangeCell) -> bool {
    range.core().has_flag(RANGE_IS_LIVE)
}

/// Whether `range` is a StaticRange that is not valid.
/// https://dom.spec.whatwg.org/#staticrange-valid
pub(super) fn is_invalid_static_range(main_thread: &MainThread<'_>, range: &RangeCell) -> bool {
    !range_is_live(range) && !static_range_is_valid(main_thread, range.core())
}

/// See [`is_invalid_static_range`], for the Rust bindings.
pub fn range_is_invalid_static_range(cx: impl OnMainThread, range: &RangeCell) -> bool {
    is_invalid_static_range(&MainThread::of(cx), range)
}

/// The text `range` covers.
/// https://dom.spec.whatwg.org/#dom-range-stringifier
pub(super) fn range_text(main_thread: &MainThread<'_>, range: &RangeCell) -> ak::Utf16String {
    stringify(main_thread, range.core())
}

/// Calls `callback` with the core of each live range of `live_ranges`, the live ranges of a document, which it must not
/// read itself.
#[inline(always)]
fn for_each_live_range(
    _main_thread: &MainThread<'_>,
    live_ranges: &WeakCoreListField,
    mut callback: impl FnMut(&RangeCore),
) {
    // SAFETY: The core of each object of the set is a LiveRangeCore, and nothing can change the set while the main thread
    //         token is borrowed.
    unsafe { live_ranges.for_each_core(|range: &LiveRangeCore| callback(&range.range)) };
}

pub(super) fn move_live_ranges(main_thread: &MainThread<'_>, old_document: NodeRef, document: NodeRef) {
    // SAFETY: The core of each object of either set is a LiveRangeCore, and nothing can change the sets or read them
    //         while the main thread token is borrowed.
    unsafe {
        old_document.document_core().live_ranges().move_to(
            document.document_core().live_ranges(),
            |range: &LiveRangeCore| {
                let is_adopted = range.start_node_document() == document;
                if is_adopted {
                    range.owner_document.set(Some(document.pointer()));
                }
                is_adopted
            },
        );
    }
    if let Some(selection) = selection_object_of(old_document)
        && selection
            .points(main_thread)
            .is_some_and(|((start_node, _), _)| start_node.document() == document)
    {
        selection.follow_range_for_script();
    }
}

fn update_owner_document(_main_thread: &MainThread<'_>, range: &LiveRangeCore) {
    let (owner_document, document) = (range.owner_document(), range.start_node_document());
    if owner_document == document {
        return;
    }
    // SAFETY: As in move_live_ranges().
    unsafe {
        owner_document
            .document_core()
            .live_ranges()
            .move_to(document.document_core().live_ranges(), |other: &LiveRangeCore| {
                core::ptr::eq(other, range)
            });
    }
    range.owner_document.set(Some(document.pointer()));
}

fn update_associated_selection(main_thread: &mut MainThread<'_>, range: &LiveRangeCore) {
    if range.range.has_flag(RANGE_IS_ASSOCIATED_WITH_SELECTION) {
        changes::selected_range_changed(main_thread, range.start_node_document());
    }
}

/// Has the selection of `document` be what `range` holds, if that is its range as script sees it.
fn have_selection_follow(document: NodeRef, range: NonNull<RangeCell>) {
    if let Some(selection) = selection_object_of(document)
        && selection.range_for_script() == Some(range)
    {
        selection.follow_range_for_script();
    }
}

/// Has `range` hold the anchor and focus of a selection that are in different trees, or stop doing so.
pub(crate) fn set_is_composed_range_of_selection(range: &RangeCell, is_composed: bool) {
    range.core().set_flag(RANGE_IS_ASSOCIATED_WITH_SELECTION, is_composed);
}

/// Tells the owner document, the selection and the highlights of `range` that its start or end was set.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn boundary_points_set(main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) {
    // SAFETY: The caller keeps the range alive.
    let core = unsafe { range.as_ref() }.live_core();
    let previous_owner_document = core.owner_document();
    have_selection_follow(previous_owner_document, range);
    update_owner_document(main_thread, core);
    update_associated_selection(main_thread, core);
    highlighted_range_changed(main_thread, previous_owner_document, range);
    if core.owner_document() != previous_owner_document {
        highlighted_range_changed(main_thread, core.owner_document(), range);
    }
}

/// As boundary_points_set(), for a boundary point in the owner document of `range`.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(crate) fn boundary_points_set_in_owner_document(main_thread: &mut MainThread<'_>, range: NonNull<RangeCell>) {
    // SAFETY: The caller keeps the range alive.
    let core = unsafe { range.as_ref() }.live_core();
    update_associated_selection(main_thread, core);
    highlighted_range_changed(main_thread, core.owner_document(), range);
}

/// Handles the live ranges that are marked with RANGE_BOUNDARY_POINT_SET_BY_MUTATION.
///
/// Allocates. Runs no script, and leaves the tree as it is.
fn live_range_boundary_points_set(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // NB: Telling a selection or highlight can collect garbage, so the marked ranges are rooted before any is told.
    let mut ranges = SmallVec::<[ForeignCellRoot; 4]>::new();
    // SAFETY: As in for_each_live_range().
    unsafe {
        document
            .document_core()
            .live_ranges()
            .for_each_core(|range: &LiveRangeCore| {
                if !range.range.has_flag(RANGE_BOUNDARY_POINT_SET_BY_MUTATION) {
                    return;
                }
                range.range.set_flag(RANGE_BOUNDARY_POINT_SET_BY_MUTATION, false);
                let cell = NonNull::from(range).byte_sub(RANGE_CORE_OFFSET);
                ranges.push(ForeignCellRoot::new(cell.cast()));
            });
    }
    for range in ranges {
        boundary_points_set_in_owner_document(main_thread, range.cell().cast());
    }
}

/// The position of one boundary point relative to another, laid out as C++'s DOM::RelativeBoundaryPointPosition, which
/// is this type.
/// https://dom.spec.whatwg.org/#concept-range-bp-position
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeBoundaryPointPosition {
    Equal,
    Before,
    After,
}

/// The DOMException a range method throws, or none.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeException {
    None,
    /// An "InvalidNodeTypeError" DOMException.
    InvalidNodeTypeError,
    /// An "IndexSizeError" DOMException.
    IndexSizeError,
    /// A "NotSupportedError" DOMException.
    NotSupportedError,
    /// A "WrongDocumentError" DOMException.
    WrongDocumentError,
    /// An "InvalidNodeTypeError" DOMException: the node has no parent.
    NodeHasNoParent,
    /// A "HierarchyRequestError" DOMException: a child the range contains is a doctype.
    ContainedChildIsADoctype,
    /// A "HierarchyRequestError" DOMException: the range's start node cannot take the node that is inserted.
    InappropriateStartNodeForInsertion,
    /// An "InvalidStateError" DOMException: a node that is not a Text node is partially contained in the range.
    NonTextNodeIsPartiallyContained,
    /// An "InvalidNodeTypeError" DOMException: the new parent is a Document, DocumentType or DocumentFragment node.
    InvalidNewParentType,
    /// An "IndexSizeError" DOMException: substringing data was given an offset past the node's length.
    SubstringOffsetOutOfRange,
    /// An "IndexSizeError" DOMException: replacing data was given an offset past the node's length.
    ReplacementOffsetOutOfRange,
    /// An "IndexSizeError" DOMException: splitting a Text node was given an offset past its length.
    SplitOffsetOutOfRange,
    /// The DOMException ensuring pre-insert validity throws, the PreInsertValidity the argument is.
    PreInsertValidity,
    /// A step of cloning a node that C++ runs threw, and the clone scope holds the exception.
    CloneThrew,
}

/// What a range method that compares returns, or the DOMException it throws instead.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeComparison {
    pub exception: RangeException,
    pub value: i16,
}

impl RangeComparison {
    fn value(value: i16) -> Self {
        Self {
            exception: RangeException::None,
            value,
        }
    }

    fn exception(exception: RangeException) -> Self {
        Self { exception, value: 0 }
    }
}

/// Which boundary point of a range to set.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartOrEnd {
    Start,
    End,
}

/// An offset as a range keeps it: a WebIDL unsigned long.
#[inline(always)]
pub(super) fn offset(value: usize) -> u32 {
    u32::try_from(value).expect("a boundary point's offset fits in an unsigned long")
}

/// https://dom.spec.whatwg.org/#concept-range-bp-position
pub fn position_of_boundary_point(
    (node_a, offset_a): (Node<'_>, u32),
    (node_b, offset_b): (Node<'_>, u32),
) -> RelativeBoundaryPointPosition {
    use RelativeBoundaryPointPosition::*;

    // The position of a boundary point (nodeA, offsetA) relative to a boundary point (nodeB, offsetB) is before,
    // equal, or after, as returned by these steps:

    // 1. Assert: nodeA and nodeB have the same root.
    // NB: Nodes may not share the same root if they belong to different shadow trees, so this asserts that they share
    //     the same shadow-including root instead.
    assert!(node_a.shadow_including_root() == node_b.shadow_including_root());

    // 2. If nodeA is nodeB, then return equal if offsetA is offsetB, before if offsetA is less than offsetB, and after
    //    if offsetA is greater than offsetB.
    if node_a == node_b {
        return match offset_a.cmp(&offset_b) {
            core::cmp::Ordering::Equal => Equal,
            core::cmp::Ordering::Less => Before,
            core::cmp::Ordering::Greater => After,
        };
    }

    // NB: The steps below only compare nodes of one tree.
    if node_a.root() != node_b.root() {
        return position_of_boundary_point_in_different_trees((node_a, offset_a), (node_b, offset_b));
    }

    // 3. If nodeA is following nodeB, then if the position of (nodeB, offsetB) relative to (nodeA, offsetA) is before,
    //    return after, and if it is after, return before.
    if node_a.is_following(node_b) {
        match position_of_boundary_point((node_b, offset_b), (node_a, offset_a)) {
            Before => return After,
            After => return Before,
            Equal => {}
        }
    }

    // 4. If nodeA is an ancestor of nodeB:
    if node_a.is_ancestor_of(node_b) {
        // 1. Let child be nodeB.
        let mut child = node_b;

        // 2. While child is not a child of nodeA, set child to its parent.
        while child.parent() != Some(node_a) {
            child = child.parent().expect("a descendant has a parent");
        }

        // 3. If child’s index is less than offsetA, then return after.
        if child.index() < offset_a as usize {
            return After;
        }
    }

    // 5. Return before.
    Before
}

/// The position of one boundary point relative to another, whose nodes have the same shadow-including root but not the
/// same root. A shadow root comes before the children of its host, as in shadow-including tree order.
/// https://dom.spec.whatwg.org/#concept-shadow-including-tree-order
fn position_of_boundary_point_in_different_trees(
    (node_a, offset_a): (Node<'_>, u32),
    (node_b, offset_b): (Node<'_>, u32),
) -> RelativeBoundaryPointPosition {
    // The places that lead from the shadow-including root to a boundary point, which order an offset of 0, the shadow
    // root, the first child, an offset of 1, the second child, and so on.
    let places_to = |mut node: Node<'_>, node_offset: u32| {
        let mut places = SmallVec::<[usize; 32]>::new();
        places.push(match node_offset {
            0 => 0,
            _ => 2 * node_offset as usize + 1,
        });
        loop {
            if let Some(parent) = node.parent() {
                places.push(2 * node.index() + 2);
                node = parent;
            } else if node.is_shadow_root()
                && let Some(host) = node.host()
            {
                places.push(1);
                node = host;
            } else {
                break;
            }
        }
        places.reverse();
        places
    };
    match places_to(node_a, offset_a).cmp(&places_to(node_b, offset_b)) {
        core::cmp::Ordering::Less => RelativeBoundaryPointPosition::Before,
        core::cmp::Ordering::Equal => RelativeBoundaryPointPosition::Equal,
        core::cmp::Ordering::Greater => RelativeBoundaryPointPosition::After,
    }
}

/// A node's index, worked out the first time it is asked for.
/// OPTIMIZATION: Working out a node's index walks all of its preceding siblings, so the live range steps defer it
///               until a live range needs it.
struct LazyIndex<'a> {
    node: Node<'a>,
    index: Option<u32>,
}

impl<'a> LazyIndex<'a> {
    fn new(node: Node<'a>) -> Self {
        Self { node, index: None }
    }

    fn get(&mut self) -> u32 {
        *self.index.get_or_insert_with(|| offset(self.node.index()))
    }
}

/// Steps 5.1 and 5.2 of inserting nodes, `count` of them, into `parent` before `child`, and step 18 of moving a node
/// into `parent` before `child` with a count of 1.
/// https://dom.spec.whatwg.org/#concept-node-insert
/// https://dom.spec.whatwg.org/#move
pub(crate) fn adjust_live_ranges_for_insertion(
    main_thread: &MainThread<'_>,
    parent: NodeRef,
    child: NodeRef,
    count: usize,
) {
    let live_ranges = parent.document_core().live_ranges();
    if live_ranges.is_empty() {
        return;
    }
    let count = offset(count);
    let parent_pointer = parent.read(main_thread).pointer();
    let mut child_index = LazyIndex::new(child.read(main_thread));

    // 1. For each live range whose start node is parent and start offset is greater than child’s index: increase its
    //    start offset by count.
    // 2. For each live range whose end node is parent and end offset is greater than child’s index: increase its end
    //    offset by count.
    // OPTIMIZATION: These steps are independent between ranges, so the live ranges are walked only once.
    for_each_live_range(main_thread, live_ranges, |range| {
        if range.start_container() == parent_pointer && range.start_offset.get() > child_index.get() {
            range.start_offset.set(range.start_offset.get() + count);
        }
        if range.end_container() == parent_pointer && range.end_offset.get() > child_index.get() {
            range.end_offset.set(range.end_offset.get() + count);
        }
    });
}

/// Takes back what adjust_live_ranges_for_insertion() did for `count` nodes that then weren't inserted into `parent` before
/// `child`, and keeps the boundary points on `parent` within its children where script moved `child` away meanwhile.
pub(super) fn adjust_live_ranges_for_skipped_insertion(
    main_thread: &MainThread<'_>,
    parent: NodeRef,
    child: Option<NodeRef>,
    count: usize,
) {
    let live_ranges = parent.document_core().live_ranges();
    // NB: An insertion before null adjusts no range.
    let Some(child) = child.filter(|_| !live_ranges.is_empty()) else {
        return;
    };
    let count = offset(count);
    let parent_pointer = parent.read(main_thread).pointer();
    let length = offset(parent.children().count());
    let child_index = (child.parent() == Some(parent)).then(|| offset(child.read(main_thread).index()));
    let adjusted = |offset: u32| {
        let was_moved = child_index.is_some_and(|index| offset > index);
        offset.saturating_sub(if was_moved { count } else { 0 }).min(length)
    };
    for_each_live_range(main_thread, live_ranges, |range| {
        if range.start_container() == parent_pointer {
            range.start_offset.set(adjusted(range.start_offset.get()));
        }
        if range.end_container() == parent_pointer {
            range.end_offset.set(adjusted(range.end_offset.get()));
        }
    });
}

/// https://dom.spec.whatwg.org/#live-range-pre-remove-steps
#[inline(always)]
pub(crate) fn live_range_pre_remove_steps(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // OPTIMIZATION: Most documents have no live range, so the check for none is inlined into the removal.
    if node.document_core().live_ranges().is_empty() {
        return;
    }
    if run_live_range_pre_remove_steps(main_thread, node.read(main_thread)) {
        live_range_boundary_points_set(main_thread, node.document());
    }
    let parent = node.parent().expect("a node that is removed has a parent");
    selection_leaves_removed_shadow_host(main_thread, parent, Some(node));
}

/// The live range pre-remove steps for each child of `parent`, which are all removed, run at once before the first is
/// removed. Each child is the first child when its turn comes, so the steps for every child together leave each boundary
/// point that is in a child, or on `parent`, at (`parent`, 0).
/// https://dom.spec.whatwg.org/#live-range-pre-remove-steps
pub(crate) fn live_range_pre_remove_steps_for_all_children(main_thread: &mut MainThread<'_>, parent: NodeRef) {
    if parent.document_core().live_ranges().is_empty() {
        return;
    }
    if run_live_range_pre_remove_steps_for_all_children(main_thread, parent.read(main_thread)) {
        live_range_boundary_points_set(main_thread, parent.document());
    }
    selection_leaves_removed_shadow_host(main_thread, parent, None);
}

/// Has the selection of `document` be where script sees it, if that is elsewhere because the user selected something in a
/// shadow tree of the user agent, and `is_leaving` holds for the node there that the range of the selection starts in.
///
/// Allocates. Runs no script, and leaves the tree as it is.
fn selection_leaves_user_agent_shadow_tree(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    is_leaving: impl FnOnce(NodeRef) -> bool,
) {
    let Some(selection) = selection_object_of(document) else {
        return;
    };
    if selection.range() == selection.range_for_script() {
        return;
    }
    let start = selection.points(main_thread).map(|(start, _)| start);
    if start.is_some_and(|(start_node, _)| is_leaving(start_node)) {
        selection.follow_range_for_script();
        changes::selection_left_user_agent_shadow_tree(main_thread, document);
    }
}

/// Has the selection leave `shadow_root`, a shadow tree of the user agent that its host is about to drop.
///
/// Allocates. Runs no script, and leaves the tree as it is.
pub(super) fn selection_leaves_dropped_shadow_tree(main_thread: &mut MainThread<'_>, shadow_root: NodeRef) {
    selection_leaves_user_agent_shadow_tree(main_thread, shadow_root.document(), |start_node| {
        is_shadow_including_inclusive_descendant_of(start_node, shadow_root)
    });
}

/// Has the selection leave the shadow tree of the user agent whose host is about to be removed with `node`, or with the
/// children of `parent` without one.
///
/// Allocates. Runs no script, and leaves the tree as it is.
fn selection_leaves_removed_shadow_host(main_thread: &mut MainThread<'_>, parent: NodeRef, node: Option<NodeRef>) {
    selection_leaves_user_agent_shadow_tree(main_thread, parent.document(), |start_node| {
        let host = start_node.root().host();
        host.is_some_and(|host| is_removed_with(host, parent, node))
    });
}

fn shadow_including_inclusive_ancestors(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(Some(node), |node| node.parent_or_shadow_host())
}

/// Whether `other` is removed with `node`, or with the children of `parent` without one.
fn is_removed_with(other: NodeRef, parent: NodeRef, node: Option<NodeRef>) -> bool {
    shadow_including_inclusive_ancestors(other)
        .any(|ancestor| node.map_or(ancestor.parent() == Some(parent), |node| ancestor == node))
}

/// The live range pre-remove steps for the range of the selection that holds an anchor and focus in different trees,
/// given `node`, or each child of `parent` without one. Answers whether they set its start or end, and marks it if so.
fn update_composed_range(main_thread: &MainThread<'_>, parent: Node<'_>, node: Option<Node<'_>>) -> Option<()> {
    let selection = selection_object_of(NodeRef::from(parent.document()))?;
    let range = selection.composed_range()?.core();
    let is_removed = |other: Node<'_>| is_removed_with(other.into(), parent.into(), node.map(NodeRef::from));
    let index = || node.map_or(0, |node| offset(node.index()));
    let points = || (range.start(main_thread), range.end(main_thread));
    let (start, end) = points();
    if is_removed(start.0) {
        range.set_start(parent.pointer(), index());
    }
    if is_removed(end.0) {
        range.set_end(parent.pointer(), index());
    }

    // Removing children of a host can leave the end before the first child of the host, which comes before the shadow
    // tree that the start is in.
    let ((start_node, start_offset), (end_node, end_offset)) = points();
    if (end_node, end_offset) == (parent, 0)
        && shadow_including_inclusive_ancestors(start_node.into())
            .skip(1)
            .any(|ancestor| ancestor == NodeRef::from(parent))
    {
        range.set_start(end_node.pointer(), end_offset);
        range.set_end(start_node.pointer(), start_offset);
        selection.reverse_direction();
    }
    (points() != (start, end)).then(|| range.mark_boundary_point_set_by_mutation())
}

/// The live range pre-remove steps given `node`, but for telling the selection and highlights of the live ranges whose
/// start or end they set, which they mark instead. Answers whether they marked any.
/// https://dom.spec.whatwg.org/#live-range-pre-remove-steps
#[inline(never)]
fn run_live_range_pre_remove_steps(main_thread: &MainThread<'_>, node: Node<'_>) -> bool {
    let node_ref = NodeRef::from(node);
    let live_ranges = node_ref.document_core().live_ranges();
    let node_root = node.root();

    // The live range pre-remove steps given a node node, are:

    // 1. Let parent be node’s parent.
    let parent = node.parent();

    // 2. Assert: parent is non-null.
    let parent = parent.expect("a node that is removed has a parent");
    let parent_pointer = parent.pointer();

    // 3. Let index be node’s index.
    let mut index = LazyIndex::new(node);

    // OPTIMIZATION: A node of another tree is no inclusive descendant of node, which its root tells without a walk, and
    //               only node is an inclusive descendant of a node without children. Many boundary points share their
    //               node, so the answer for the last node asked about is kept.
    let node_has_children = node.first_child().is_some();
    let mut last_answer: Option<(*const NodeCell, bool)> = None;
    let mut is_inclusive_descendant_of_node = |other: Node<'_>| {
        if other == node {
            return true;
        }
        if !node_has_children || other.root() != node_root {
            return false;
        }
        if let Some((last_node, answer)) = last_answer
            && core::ptr::eq(last_node, other.cell())
        {
            return answer;
        }
        let answer = node.is_ancestor_of(other);
        last_answer = Some((other.cell() as *const NodeCell, answer));
        answer
    };
    let mut any_boundary_point_set = false;

    // 4. For each live range whose start node is an inclusive descendant of node, set its start to (parent, index).
    // 5. For each live range whose end node is an inclusive descendant of node, set its end to (parent, index).
    // 6. For each live range whose start node is parent and start offset is greater than index, decrease its start
    //    offset by 1.
    // 7. For each live range whose end node is parent and end offset is greater than index, decrease its end offset
    //    by 1.
    // OPTIMIZATION: These steps are independent between ranges, so the live ranges are walked only once.
    for_each_live_range(main_thread, live_ranges, |range| {
        if is_inclusive_descendant_of_node(range.start(main_thread).0) {
            range.set_start(parent_pointer, index.get());
            range.mark_boundary_point_set_by_mutation();
            any_boundary_point_set = true;
        }
        if is_inclusive_descendant_of_node(range.end(main_thread).0) {
            range.set_end(parent_pointer, index.get());
            range.mark_boundary_point_set_by_mutation();
            any_boundary_point_set = true;
        }
        if range.start_container() == parent_pointer && range.start_offset.get() > index.get() {
            range.start_offset.set(range.start_offset.get() - 1);
        }
        if range.end_container() == parent_pointer && range.end_offset.get() > index.get() {
            range.end_offset.set(range.end_offset.get() - 1);
        }
    });
    any_boundary_point_set | update_composed_range(main_thread, parent, Some(node)).is_some()
}

/// The live range pre-remove steps for each child of `parent` at once, but for telling the selection and highlights
/// of the live ranges whose start or end they set, which they mark instead. Answers whether they marked any.
fn run_live_range_pre_remove_steps_for_all_children(main_thread: &MainThread<'_>, parent: Node<'_>) -> bool {
    let parent_ref = NodeRef::from(parent);
    let live_ranges = parent_ref.document_core().live_ranges();
    let parent_pointer = parent.pointer();
    let parent_root = parent.root();
    // OPTIMIZATION: As in run_live_range_pre_remove_steps(), the answer for the last node asked about is kept.
    let mut last_answer: Option<(*const NodeCell, bool)> = None;
    let mut is_descendant_of_parent = |other: Node<'_>| {
        if other.root() != parent_root {
            return false;
        }
        if let Some((last_node, answer)) = last_answer
            && core::ptr::eq(last_node, other.cell())
        {
            return answer;
        }
        let answer = parent.is_ancestor_of(other);
        last_answer = Some((other.cell() as *const NodeCell, answer));
        answer
    };
    let mut any_boundary_point_set = false;
    for_each_live_range(main_thread, live_ranges, |range| {
        let (start_node, _) = range.start(main_thread);
        if start_node == parent {
            range.start_offset.set(0);
        } else if is_descendant_of_parent(start_node) {
            range.set_start(parent_pointer, 0);
            range.mark_boundary_point_set_by_mutation();
            any_boundary_point_set = true;
        }
        let (end_node, _) = range.end(main_thread);
        if end_node == parent {
            range.end_offset.set(0);
        } else if is_descendant_of_parent(end_node) {
            range.set_end(parent_pointer, 0);
            range.mark_boundary_point_set_by_mutation();
            any_boundary_point_set = true;
        }
    });
    any_boundary_point_set | update_composed_range(main_thread, parent, None).is_some()
}

/// Steps 8 to 11 of replacing data of `node` with `offset`, `count`, which is clamped to the node's length already, and
/// data whose length is `data_length`, for each live range but `range_to_skip`.
/// https://dom.spec.whatwg.org/#concept-cd-replace
pub(super) fn adjust_live_ranges_for_replaced_data(
    main_thread: &MainThread<'_>,
    node: Node<'_>,
    replace_offset: usize,
    count: usize,
    data_length: usize,
    range_to_skip: Option<&RangeCore>,
) {
    let node_ref = NodeRef::from(node);
    let live_ranges = node_ref.document_core().live_ranges();
    if live_ranges.is_empty() {
        return;
    }
    let node_pointer = node.pointer();
    let replaced_end = offset(replace_offset + count);
    let replace_offset = offset(replace_offset);
    let (data_length, count) = (offset(data_length), offset(count));
    let moved = |boundary_offset: u32| boundary_offset + data_length - count;

    // 8. For each live range whose start node is node and start offset is greater than offset but less than or equal to
    //    offset + count: set its start offset to offset.
    // 9. For each live range whose end node is node and end offset is greater than offset but less than or equal to
    //    offset + count: set its end offset to offset.
    // 10. For each live range whose start node is node and start offset is greater than offset + count: increase its
    //     start offset by data’s length and decrease it by count.
    // 11. For each live range whose end node is node and end offset is greater than offset + count: increase its end
    //     offset by data’s length and decrease it by count.
    // OPTIMIZATION: These steps are independent between ranges, so the live ranges are walked only once.
    for_each_live_range(main_thread, live_ranges, |range| {
        if range_to_skip.is_some_and(|range_to_skip| core::ptr::eq(range, range_to_skip)) {
            return;
        }
        if range.start_container() == node_pointer {
            let start_offset = range.start_offset.get();
            if start_offset > replace_offset && start_offset <= replaced_end {
                range.start_offset.set(replace_offset);
            } else if start_offset > replaced_end {
                range.start_offset.set(moved(start_offset));
            }
        }
        if range.end_container() == node_pointer {
            let end_offset = range.end_offset.get();
            if end_offset > replace_offset && end_offset <= replaced_end {
                range.end_offset.set(replace_offset);
            } else if end_offset > replaced_end {
                range.end_offset.set(moved(end_offset));
            }
        }
    });
}

/// Steps 7.2 to 7.5 of splitting `node` at `split_offset`, after `new_node` has been inserted into `parent`, node's
/// parent.
/// https://dom.spec.whatwg.org/#concept-text-split
pub(super) fn adjust_live_ranges_for_split_text(
    main_thread: &MainThread<'_>,
    node: Node<'_>,
    new_node: Node<'_>,
    split_offset: usize,
    parent: Node<'_>,
) {
    let node_ref = NodeRef::from(node);
    let live_ranges = node_ref.document_core().live_ranges();
    if live_ranges.is_empty() {
        return;
    }
    let (node_pointer, new_node_pointer, parent_pointer) = (node.pointer(), new_node.pointer(), parent.pointer());
    let split_offset = offset(split_offset);
    let mut node_index = LazyIndex::new(node);

    // 2. For each live range whose start node is node and start offset is greater than offset, set its start node to
    //    newNode and decrease its start offset by offset.
    // 3. For each live range whose end node is node and end offset is greater than offset, set its end node to newNode
    //    and decrease its end offset by offset.
    // 4. For each live range whose start node is parent and start offset is equal to the index of node plus 1, increase
    //    its start offset by 1.
    // 5. For each live range whose end node is parent and end offset is equal to the index of node plus 1, increase its
    //    end offset by 1.
    // OPTIMIZATION: These steps are independent between ranges, so the live ranges are walked only once.
    for_each_live_range(main_thread, live_ranges, |range| {
        if range.start_container() == node_pointer && range.start_offset.get() > split_offset {
            range.set_start(new_node_pointer, range.start_offset.get() - split_offset);
        }
        if range.end_container() == node_pointer && range.end_offset.get() > split_offset {
            range.set_end(new_node_pointer, range.end_offset.get() - split_offset);
        }
        if range.start_container() == parent_pointer && range.start_offset.get() == node_index.get() + 1 {
            range.start_offset.set(range.start_offset.get() + 1);
        }
        if range.end_container() == parent_pointer && range.end_offset.get() == node_index.get() + 1 {
            range.end_offset.set(range.end_offset.get() + 1);
        }
    });
}

/// Steps 6 to 9 of normalizing.
/// https://dom.spec.whatwg.org/#dom-node-normalize
pub(super) fn adjust_live_ranges_for_normalize(
    main_thread: &MainThread<'_>,
    previous_sibling: Node<'_>,
    node: Node<'_>,
    length: usize,
) {
    let node_ref = NodeRef::from(node);
    let live_ranges = node_ref.document_core().live_ranges();
    if live_ranges.is_empty() {
        return;
    }
    let (previous_sibling_pointer, node_pointer) = (previous_sibling.pointer(), node.pointer());
    let parent_pointer = node.parent().map(Node::pointer);
    let length = offset(length);
    let mut node_index = LazyIndex::new(node);

    // 6. For each live range whose start node is node, set its start to (previousSibling, length + its start offset).
    // 7. For each live range whose end node is node, set its end to (previousSibling, length + its end offset).
    // 8. For each live range whose start node is node's parent and start offset is node's index, set its start to
    //    (previousSibling, length).
    // 9. For each live range whose end node is node's parent and end offset is node's index, set its end to
    //    (previousSibling, length).
    // OPTIMIZATION: These steps are independent between ranges, so the live ranges are walked only once.
    for_each_live_range(main_thread, live_ranges, |range| {
        if range.start_container() == node_pointer {
            range.set_start(previous_sibling_pointer, length + range.start_offset.get());
        }
        if range.end_container() == node_pointer {
            range.set_end(previous_sibling_pointer, length + range.end_offset.get());
        }
        if Some(range.start_container()) == parent_pointer && range.start_offset.get() == node_index.get() {
            range.set_start(previous_sibling_pointer, length);
        }
        if Some(range.end_container()) == parent_pointer && range.end_offset.get() == node_index.get() {
            range.set_end(previous_sibling_pointer, length);
        }
    });
}

/// https://dom.spec.whatwg.org/#concept-range-bp-set
///
/// Answers which DOMException to throw, if one is thrown. The caller tells the range's document, selection and
/// highlights of the change.
pub(crate) fn set_the_start_or_end(
    main_thread: &MainThread<'_>,
    range: &RangeCore,
    node: Node<'_>,
    node_offset: u32,
    start_or_end: StartOrEnd,
) -> RangeException {
    match start_and_end_after_setting(
        range.start(main_thread),
        range.end(main_thread),
        node,
        node_offset,
        start_or_end,
    ) {
        Ok(((start_node, start_offset), (end_node, end_offset))) => {
            range.set_start(start_node.pointer(), start_offset);
            range.set_end(end_node.pointer(), end_offset);
            RangeException::None
        }
        Err(exception) => exception,
    }
}

/// A boundary point, https://dom.spec.whatwg.org/#concept-range-bp, as a node and an offset.
pub(crate) type NodeAndOffset<'a> = (Node<'a>, u32);

/// https://dom.spec.whatwg.org/#concept-range-bp-set
///
/// The start and the end that a range whose start is `start` and whose end is `end` has after its start or end is set
/// to the boundary point (`node`, `node_offset`), or the DOMException that setting it throws.
pub(crate) fn start_and_end_after_setting<'a>(
    start: NodeAndOffset<'a>,
    end: NodeAndOffset<'a>,
    node: Node<'a>,
    node_offset: u32,
    start_or_end: StartOrEnd,
) -> Result<(NodeAndOffset<'a>, NodeAndOffset<'a>), RangeException> {
    // To set the start or end of a range to a boundary point (node, offset):

    // 1. If node is a doctype, then throw an "InvalidNodeTypeError" DOMException.
    if node.node_type() == NodeType::DOCUMENT_TYPE_NODE {
        return Err(RangeException::InvalidNodeTypeError);
    }

    // 2. If offset is greater than node’s length, then throw an "IndexSizeError" DOMException.
    if node_offset as usize > node.length() {
        return Err(RangeException::IndexSizeError);
    }

    // 3. Let boundaryPoint be the boundary point (node, offset).
    let boundary_point = (node, node_offset);
    // NB: The root of a live range is the root of its start node.
    let range_root_is_not_node_root = start.0.root().pointer() != node.root().pointer();
    let (mut start, mut end) = (start, end);

    // 4. Switch on how these steps were invoked:
    match start_or_end {
        // -> If these steps were invoked as "set the start"
        StartOrEnd::Start => {
            // 1. If range’s root is not node’s root or boundaryPoint is after range’s end, then set range’s end to
            //    boundaryPoint.
            if range_root_is_not_node_root
                || position_of_boundary_point(boundary_point, end) == RelativeBoundaryPointPosition::After
            {
                end = boundary_point;
            }

            // 2. Set range’s start to boundaryPoint.
            start = boundary_point;
        }
        // -> If these steps were invoked as "set the end"
        StartOrEnd::End => {
            // 1. If range’s root is not node’s root or boundaryPoint is before range’s start, then set range’s start
            //    to boundaryPoint.
            if range_root_is_not_node_root
                || position_of_boundary_point(boundary_point, start) == RelativeBoundaryPointPosition::Before
            {
                start = boundary_point;
            }

            // 2. Set range’s end to boundaryPoint.
            end = boundary_point;
        }
    }
    Ok((start, end))
}

/// How compareBoundaryPoints() compares, laid out as C++'s DOM::Range::HowToCompareBoundaryPoints, whose values these
/// are.
/// https://dom.spec.whatwg.org/#dom-range-start_to_start
const START_TO_START: u16 = 0;
const START_TO_END: u16 = 1;
const END_TO_END: u16 = 2;
const END_TO_START: u16 = 3;

/// https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
fn compare_boundary_points(
    main_thread: &MainThread<'_>,
    this: &RangeCore,
    how: u16,
    source_range: &RangeCore,
) -> RangeComparison {
    // The compareBoundaryPoints(how, sourceRange) method steps are:

    // 1. If how is not one of
    //    - START_TO_START,
    //    - START_TO_END,
    //    - END_TO_END, and
    //    - END_TO_START,
    //    then throw a "NotSupportedError" DOMException.
    if !matches!(how, START_TO_START | START_TO_END | END_TO_END | END_TO_START) {
        return RangeComparison::exception(RangeException::NotSupportedError);
    }

    // 2. If this’s root is not sourceRange’s root, then throw a "WrongDocumentError" DOMException.
    if this.root(main_thread) != source_range.root(main_thread) {
        return RangeComparison::exception(RangeException::WrongDocumentError);
    }

    // 3. Let thisPoint and sourcePoint be null.
    // 4. Switch on how:
    let (this_point, source_point) = match how {
        // START_TO_START:
        //     Set thisPoint to this’s start and sourcePoint to sourceRange’s start.
        START_TO_START => (this.start(main_thread), source_range.start(main_thread)),
        // START_TO_END:
        //     Set thisPoint to this’s end and sourcePoint to sourceRange’s start.
        START_TO_END => (this.end(main_thread), source_range.start(main_thread)),
        // END_TO_END:
        //     Set thisPoint to this’s end and sourcePoint to sourceRange’s end.
        END_TO_END => (this.end(main_thread), source_range.end(main_thread)),
        // END_TO_START:
        //     Set thisPoint to this’s start and sourcePoint to sourceRange’s end.
        _ => (this.start(main_thread), source_range.end(main_thread)),
    };

    // 5. Switch on the position of thisPoint relative to sourcePoint:
    RangeComparison::value(match position_of_boundary_point(this_point, source_point) {
        // before
        //     Return −1.
        RelativeBoundaryPointPosition::Before => -1,
        // equal
        //     Return 0.
        RelativeBoundaryPointPosition::Equal => 0,
        // after
        //     Return 1.
        RelativeBoundaryPointPosition::After => 1,
    })
}

/// The start node of `range`.
pub fn start_container(cx: impl OnMainThread, range: &RangeCell) -> &NodeCell {
    let main_thread = MainThread::of(cx);
    let (start, _) = range.core().start(&main_thread);
    // SAFETY: The range keeps its start node alive for as long as it is borrowed.
    unsafe { &*core::ptr::from_ref(start.cell()) }
}

/// The start node of `range` and its common ancestor.
pub(crate) fn start_node_and_common_ancestor(main_thread: &MainThread<'_>, range: &RangeCell) -> (NodeRef, NodeRef) {
    let (start, _) = range.core().start(main_thread);
    let common_ancestor = get_the_common_ancestor(main_thread, range.core());
    (
        NodeRef::from_cell(start.cell(), main_thread),
        NodeRef::from_cell(common_ancestor.cell(), main_thread),
    )
}

/// https://dom.spec.whatwg.org/#get-the-common-ancestor
fn get_the_common_ancestor<'a>(main_thread: &'a MainThread<'_>, range: &RangeCore) -> Node<'a> {
    // To get the common ancestor of a live range range:

    // 1. Let container be range’s start node.
    let (mut container, _) = range.start(main_thread);
    let (end_node, _) = range.end(main_thread);

    // 2. While container is not an inclusive ancestor of range’s end node: set container to container’s parent.
    while !container.is_inclusive_ancestor_of(end_node) {
        container = container
            .parent()
            .expect("a range's start node and end node share a root");
    }

    // 3. Return container.
    container
}

/// https://dom.spec.whatwg.org/#dom-range-ispointinrange
pub(crate) fn is_point_in_range(
    main_thread: &MainThread<'_>,
    this: &RangeCore,
    node: Node<'_>,
    node_offset: u32,
) -> RangeComparison {
    // The isPointInRange(node, offset) method steps are:

    // 1. If node’s root is not this’s root, then return false.
    if node.root().pointer() != this.root(main_thread) {
        return RangeComparison::value(0);
    }

    // 2. If node is a doctype, then throw an "InvalidNodeTypeError" DOMException.
    if node.node_type() == NodeType::DOCUMENT_TYPE_NODE {
        return RangeComparison::exception(RangeException::InvalidNodeTypeError);
    }

    // 3. If offset is greater than node’s length, then throw an "IndexSizeError" DOMException.
    if node_offset as usize > node.length() {
        return RangeComparison::exception(RangeException::IndexSizeError);
    }

    // 4. If (node, offset) is before start or after end, then return false.
    let point = (node, node_offset);
    if position_of_boundary_point(point, this.start(main_thread)) == RelativeBoundaryPointPosition::Before
        || position_of_boundary_point(point, this.end(main_thread)) == RelativeBoundaryPointPosition::After
    {
        return RangeComparison::value(0);
    }

    // 5. Return true.
    RangeComparison::value(1)
}

/// https://dom.spec.whatwg.org/#dom-range-comparepoint
pub(crate) fn compare_point(
    main_thread: &MainThread<'_>,
    this: &RangeCore,
    node: Node<'_>,
    node_offset: u32,
) -> RangeComparison {
    // The comparePoint(node, offset) method steps are:

    // 1. If node’s root is not this’s root, then throw a "WrongDocumentError" DOMException.
    if node.root().pointer() != this.root(main_thread) {
        return RangeComparison::exception(RangeException::WrongDocumentError);
    }

    // 2. If node is a doctype, then throw an "InvalidNodeTypeError" DOMException.
    if node.node_type() == NodeType::DOCUMENT_TYPE_NODE {
        return RangeComparison::exception(RangeException::InvalidNodeTypeError);
    }

    // 3. If offset is greater than node’s length, then throw an "IndexSizeError" DOMException.
    if node_offset as usize > node.length() {
        return RangeComparison::exception(RangeException::IndexSizeError);
    }

    // 4. If (node, offset) is before start, then return −1.
    let point = (node, node_offset);
    if position_of_boundary_point(point, this.start(main_thread)) == RelativeBoundaryPointPosition::Before {
        return RangeComparison::value(-1);
    }

    // 5. If (node, offset) is after end, then return 1.
    if position_of_boundary_point(point, this.end(main_thread)) == RelativeBoundaryPointPosition::After {
        return RangeComparison::value(1);
    }

    // 6. Return 0.
    RangeComparison::value(0)
}

/// https://dom.spec.whatwg.org/#dom-range-intersectsnode
fn intersects_node(main_thread: &MainThread<'_>, this: &RangeCore, node: Node<'_>) -> bool {
    boundary_points_intersect_node(this.start(main_thread), this.end(main_thread), node)
}

/// The steps of intersectsNode(node) for a range from `start` to `end`.
/// https://dom.spec.whatwg.org/#dom-range-intersectsnode
pub(crate) fn boundary_points_intersect_node(start: (Node<'_>, u32), end: (Node<'_>, u32), node: Node<'_>) -> bool {
    // The intersectsNode(node) method steps are:

    // 1. If node’s root is not this’s root, then return false.
    // NB: The root of a live range is the root of its start node.
    if node.root() != start.0.root() {
        return false;
    }

    // 2. Let parent be node’s parent.
    let parent = node.parent();

    // 3. If parent is null, then return true.
    let Some(parent) = parent else {
        return true;
    };

    // 4. Let offset be node’s index.
    let node_offset = offset(node.index());

    // 5. If (parent, offset) is before end and (parent, offset + 1) is after start, then return true.
    if position_of_boundary_point((parent, node_offset), end) == RelativeBoundaryPointPosition::Before
        && position_of_boundary_point((parent, node_offset + 1), start) == RelativeBoundaryPointPosition::After
    {
        return true;
    }

    // 6. Return false.
    false
}

/// https://dom.spec.whatwg.org/#staticrange-valid
fn static_range_is_valid(main_thread: &MainThread<'_>, range: &RangeCore) -> bool {
    let (start_node, start_offset) = range.start(main_thread);
    let (end_node, end_offset) = range.end(main_thread);

    // A StaticRange is valid if all of the following are true:
    // - Its start and end are in the same node tree.
    start_node.root() == end_node.root()
        // - Its start offset is between 0 and its start node’s length, inclusive.
        && start_offset as usize <= start_node.length()
        // - Its end offset is between 0 and its end node’s length, inclusive.
        && end_offset as usize <= end_node.length()
        // - Its start is before or equal to its end.
        && position_of_boundary_point((start_node, start_offset), (end_node, end_offset))
            != RelativeBoundaryPointPosition::After
}

/// Returns whether the range was associated with a selection before.
pub(crate) fn set_is_associated_with_selection(range: &RangeCell, is_associated: bool) -> bool {
    let core = range.live_core().range();
    let was_associated = core.has_flag(RANGE_IS_ASSOCIATED_WITH_SELECTION);
    core.set_flag(RANGE_IS_ASSOCIATED_WITH_SELECTION, is_associated);
    was_associated
}

/// Which boundary point setStartBefore(), setStartAfter(), setEndBefore() and setEndAfter() set, and to which side of
/// the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryPointBesideNode {
    StartBefore,
    StartAfter,
    EndBefore,
    EndAfter,
}

/// https://dom.spec.whatwg.org/#dom-range-setstartbefore
/// https://dom.spec.whatwg.org/#dom-range-setstartafter
/// https://dom.spec.whatwg.org/#dom-range-setendbefore
/// https://dom.spec.whatwg.org/#dom-range-setendafter
fn set_boundary_point_beside_node(
    main_thread: &MainThread<'_>,
    range: &RangeCore,
    node: Node<'_>,
    which: BoundaryPointBesideNode,
) -> RangeException {
    // 1. Let parent be node’s parent.
    // 2. If parent is null, then throw an "InvalidNodeTypeError" DOMException.
    let Some(parent) = node.parent() else {
        return RangeException::NodeHasNoParent;
    };

    let index = offset(node.index());
    match which {
        // 3. Set the start of this to boundary point (parent, node’s index).
        BoundaryPointBesideNode::StartBefore => {
            set_the_start_or_end(main_thread, range, parent, index, StartOrEnd::Start)
        }
        // 3. Set the start of this to boundary point (parent, node’s index plus 1).
        BoundaryPointBesideNode::StartAfter => {
            set_the_start_or_end(main_thread, range, parent, index + 1, StartOrEnd::Start)
        }
        // 3. Set the end of this to boundary point (parent, node’s index).
        BoundaryPointBesideNode::EndBefore => set_the_start_or_end(main_thread, range, parent, index, StartOrEnd::End),
        // 3. Set the end of this to boundary point (parent, node’s index plus 1).
        BoundaryPointBesideNode::EndAfter => {
            set_the_start_or_end(main_thread, range, parent, index + 1, StartOrEnd::End)
        }
    }
}

/// https://dom.spec.whatwg.org/#concept-range-select
pub(super) fn select(range: &RangeCore, node: Node<'_>) -> RangeException {
    // 1. Let parent be node’s parent.
    // 2. If parent is null, then throw an "InvalidNodeTypeError" DOMException.
    let Some(parent) = node.parent() else {
        return RangeException::NodeHasNoParent;
    };

    // 3. Let index be node’s index.
    let index = offset(node.index());

    // 4. Set range’s start to boundary point (parent, index).
    range.set_start(parent.pointer(), index);

    // 5. Set range’s end to boundary point (parent, index plus 1).
    range.set_end(parent.pointer(), index + 1);
    RangeException::None
}

/// https://dom.spec.whatwg.org/#dom-range-collapse
pub(crate) fn collapse(range: &RangeCore, to_start: bool) {
    // The collapse(toStart) method steps are to, if toStart is true, set end to start; otherwise set start to end.
    match to_start {
        true => range.set_end(range.start_container(), range.start_offset.get()),
        false => range.set_start(range.end_container(), range.end_offset.get()),
    }
}

/// https://dom.spec.whatwg.org/#dom-range-selectnodecontents
fn select_node_contents(range: &RangeCore, node: Node<'_>) -> RangeException {
    // 1. If node is a doctype, throw an "InvalidNodeTypeError" DOMException.
    if node.node_type() == NodeType::DOCUMENT_TYPE_NODE {
        return RangeException::InvalidNodeTypeError;
    }

    // 2. Let length be the length of node.
    let length = offset(node.length());

    // 3. Set start to the boundary point (node, 0).
    range.set_start(node.pointer(), 0);

    // 4. Set end to the boundary point (node, length).
    range.set_end(node.pointer(), length);
    RangeException::None
}

/// The node after `node` and its descendants in tree order.
#[inline(always)]
fn next_after_subtree(node: Node<'_>) -> Option<Node<'_>> {
    node.next_after_subtree(node.root())
}

/// https://dom.spec.whatwg.org/#dom-range-stringifier
fn stringify(main_thread: &MainThread<'_>, range: &RangeCore) -> ak::Utf16String {
    text_between(range.start(main_thread), range.end(main_thread))
}

/// The stringifier of a range given its ordered, in-bounds boundary points.
/// https://dom.spec.whatwg.org/#dom-range-stringifier
pub(crate) fn text_between(
    (start_node, start_offset): (Node<'_>, u32),
    (end_node, end_offset): (Node<'_>, u32),
) -> ak::Utf16String {
    // 1. Let s be the empty string.
    let mut s = ConcatenatedUnits::new();

    // 2. If this’s start node is this’s end node and it is a Text node, then return the substring of that Text node’s
    //    data beginning at this’s start offset and ending at this’s end offset.
    if start_node == end_node && is_text(start_node) {
        return substring_of_data(
            start_node.data(),
            start_offset as usize,
            (end_offset - start_offset) as usize,
        );
    }

    let first_node = match is_character_data(start_node) {
        true => Some(start_node),
        false => match start_node.children().nth(start_offset as usize) {
            Some(child) => Some(child),
            None if start_offset != 0 => next_after_subtree(start_node),
            None => Some(start_node),
        },
    };
    let past_last_node = match is_character_data(end_node) {
        true => next_after_subtree(end_node),
        false => end_node
            .children()
            .nth(end_offset as usize)
            .or_else(|| next_after_subtree(end_node)),
    };

    // 3. If this’s start node is a Text node, then append the substring of that node’s data from this’s start offset
    //    until the end to s.
    // 4. Append the concatenation of the data of all Text nodes that are contained in this, in tree order, to s.
    // 5. If this’s end node is a Text node, then append the substring of that node’s data from its start until this’s
    //    end offset to s.
    // OPTIMIZATION: Perform these steps in one tree-order traversal instead of testing every candidate node for
    //               containment, which would repeatedly compare its boundaries with the range boundaries.
    let mut node = first_node;
    while let Some(current) = node
        && Some(current) != past_last_node
    {
        if is_text(current) {
            let units = current.data().units();
            if current == start_node {
                s.append(units_slice(units, start_offset as usize, usize::MAX));
            } else if current == end_node {
                s.append(units_slice(units, 0, end_offset as usize));
            } else {
                s.append(units);
            }
        }
        node = current.next_in_tree_order();
    }

    // 6. Return s.
    s.into_string()
}

/// Whether `node` is contained in `range`.
/// https://dom.spec.whatwg.org/#contained
pub(crate) fn range_contains_node(main_thread: &MainThread<'_>, range: &RangeCell, node: Node<'_>) -> bool {
    contains_node(main_thread, range.core(), node)
}

/// The common ancestor of `range`.
/// https://dom.spec.whatwg.org/#concept-range-common-ancestor
pub(crate) fn range_common_ancestor<'a>(main_thread: &'a MainThread<'_>, range: &RangeCell) -> Node<'a> {
    get_the_common_ancestor(main_thread, range.core())
}

/// https://dom.spec.whatwg.org/#contained
fn contains_node(main_thread: &MainThread<'_>, range: &RangeCore, node: Node<'_>) -> bool {
    // A node node is contained in a live range range if node’s root is range’s root, and (node, 0) is after range’s
    // start, and (node, node’s length) is before range’s end.
    node.root().pointer() == range.root(main_thread)
        && position_of_boundary_point((node, 0), range.start(main_thread)) == RelativeBoundaryPointPosition::After
        && position_of_boundary_point((node, offset(node.length())), range.end(main_thread))
            == RelativeBoundaryPointPosition::Before
}

// The entry points of the Rust bindings of the members of AbstractRange and Range, which libweb_bindings_rust calls as
// Rust functions through dom::bindings, and which mint the main thread token for their call.

/// The node that a range keeps alive for as long as the caller holds the range.
#[inline(always)]
fn cell_kept_by_range<'a>(_range: &'a RangeCore, node: Node<'_>) -> &'a NodeCell {
    // SAFETY: The node lives as long as the range keeps it, which is for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// https://dom.spec.whatwg.org/#dom-range-startcontainer
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn range_start_container(cx: impl OnMainThread, this: &RangeCore) -> &NodeCell {
    let main_thread = MainThread::of(cx);
    // The startContainer getter steps are to return this’s start node.
    cell_kept_by_range(this, this.start(&main_thread).0)
}

/// https://dom.spec.whatwg.org/#dom-range-endcontainer
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn range_end_container(cx: impl OnMainThread, this: &RangeCore) -> &NodeCell {
    let main_thread = MainThread::of(cx);
    // The endContainer getter steps are to return this’s end node.
    cell_kept_by_range(this, this.end(&main_thread).0)
}

/// https://dom.spec.whatwg.org/#dom-range-startoffset
#[inline(always)]
pub fn range_start_offset(this: &RangeCore) -> u32 {
    // The startOffset getter steps are to return this’s start offset.
    this.start_offset()
}

/// https://dom.spec.whatwg.org/#dom-range-endoffset
#[inline(always)]
pub fn range_end_offset(this: &RangeCore) -> u32 {
    // The endOffset getter steps are to return this’s end offset.
    this.end_offset()
}

/// https://dom.spec.whatwg.org/#dom-range-collapsed
#[inline(always)]
pub fn range_collapsed(this: &RangeCore) -> bool {
    // The collapsed getter steps are to return true if this is collapsed; otherwise false.
    // A range is collapsed if its start node is its end node and its start offset is its end offset.
    this.start_container() == this.end_container() && this.start_offset() == this.end_offset()
}

/// https://dom.spec.whatwg.org/#dom-range-commonancestorcontainer
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn range_common_ancestor_container(cx: impl OnMainThread, this: &RangeCell) -> &NodeCell {
    let main_thread = MainThread::of(cx);
    // The commonAncestorContainer getter steps are to return the result of getting the common ancestor of this.
    cell_kept_by_range(this.core(), get_the_common_ancestor(&main_thread, this.core()))
}

/// https://dom.spec.whatwg.org/#dom-range-compareboundarypoints
#[inline(always)]
pub fn range_compare_boundary_points(
    cx: impl OnMainThread,
    this: &RangeCell,
    how: u16,
    source_range: &RangeCell,
) -> RangeComparison {
    let main_thread = MainThread::of(cx);
    compare_boundary_points(&main_thread, this.core(), how, source_range.core())
}

/// https://dom.spec.whatwg.org/#dom-range-ispointinrange
///
/// Answers the result as a value of 1 or 0.
///
/// # Safety
///
/// The range and node must be live.
#[inline(always)]
pub unsafe fn range_is_point_in_range(
    cx: impl OnMainThread,
    this: &RangeCell,
    node: &NodeCell,
    node_offset: u32,
) -> RangeComparison {
    let main_thread = MainThread::of(cx);
    // SAFETY: The node is live, and nothing changes the DOM while the token is borrowed.
    let node = unsafe { Node::from_cell(node, &main_thread) };
    is_point_in_range(&main_thread, this.core(), node, node_offset)
}

/// https://dom.spec.whatwg.org/#dom-range-comparepoint
///
/// # Safety
///
/// The range and node must be live.
#[inline(always)]
pub unsafe fn range_compare_point(
    cx: impl OnMainThread,
    this: &RangeCell,
    node: &NodeCell,
    node_offset: u32,
) -> RangeComparison {
    let main_thread = MainThread::of(cx);
    // SAFETY: The node is live, and nothing changes the DOM while the token is borrowed.
    let node = unsafe { Node::from_cell(node, &main_thread) };
    compare_point(&main_thread, this.core(), node, node_offset)
}

/// https://dom.spec.whatwg.org/#dom-range-intersectsnode
///
/// # Safety
///
/// The range and node must be live.
#[inline(always)]
pub unsafe fn range_intersects_node(cx: impl OnMainThread, this: &RangeCell, node: &NodeCell) -> bool {
    let main_thread = MainThread::of(cx);
    // SAFETY: The node is live, and nothing changes the DOM while the token is borrowed.
    let node = unsafe { Node::from_cell(node, &main_thread) };
    intersects_node(&main_thread, this.core(), node)
}

/// A method of Range that sets its boundary points, as the Rust bindings run it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetBoundaryPoints {
    /// https://dom.spec.whatwg.org/#dom-range-setstart
    SetStart(u32),
    /// https://dom.spec.whatwg.org/#dom-range-setend
    SetEnd(u32),
    /// setStartBefore(), setStartAfter(), setEndBefore() and setEndAfter().
    BesideNode(BoundaryPointBesideNode),
    /// https://dom.spec.whatwg.org/#dom-range-selectnode
    SelectNode,
    /// https://dom.spec.whatwg.org/#dom-range-selectnodecontents
    SelectNodeContents,
}

/// Runs `method` on `this` with `node`, and tells the range's owner document, selection and highlights that its start
/// or end was set. Answers which DOMException to throw, if one is thrown, in which case the range is as it was.
///
/// # Safety
///
/// The range and node must be live.
#[inline(always)]
pub unsafe fn range_set_boundary_points(
    cx: impl OnMainThread,
    this: &RangeCell,
    node: &NodeCell,
    method: SetBoundaryPoints,
) -> RangeException {
    let mut main_thread = MainThread::of(cx);
    let exception = {
        // SAFETY: The node is live, and nothing changes the DOM while the token is borrowed.
        let node = unsafe { Node::from_cell(node, &main_thread) };
        let core = this.core();
        match method {
            // The setStart(node, offset) method steps are to set the start of this to boundary point (node, offset).
            SetBoundaryPoints::SetStart(node_offset) => {
                set_the_start_or_end(&main_thread, core, node, node_offset, StartOrEnd::Start)
            }
            // The setEnd(node, offset) method steps are to set the end of this to boundary point (node, offset).
            SetBoundaryPoints::SetEnd(node_offset) => {
                set_the_start_or_end(&main_thread, core, node, node_offset, StartOrEnd::End)
            }
            SetBoundaryPoints::BesideNode(which) => set_boundary_point_beside_node(&main_thread, core, node, which),
            // The selectNode(node) method steps are to select node within this.
            SetBoundaryPoints::SelectNode => select(core, node),
            SetBoundaryPoints::SelectNodeContents => select_node_contents(core, node),
        }
    };
    if exception == RangeException::None {
        boundary_points_set(&mut main_thread, NonNull::from(this));
    }
    exception
}

/// https://dom.spec.whatwg.org/#dom-range-collapse
///
/// Tells the range's selection and highlights of the change.
#[inline(always)]
pub fn range_collapse(cx: impl OnMainThread, this: &RangeCell, to_start: bool) {
    let mut main_thread = MainThread::of(cx);
    collapse(this.core(), to_start);
    have_selection_follow(this.live_core().owner_document(), NonNull::from(this));
    boundary_points_set_in_owner_document(&mut main_thread, NonNull::from(this));
}

/// https://dom.spec.whatwg.org/#dom-range-stringifier
#[inline(always)]
pub fn range_stringify(cx: impl OnMainThread, this: &RangeCell) -> ak::Utf16String {
    let main_thread = MainThread::of(cx);
    stringify(&main_thread, this.core())
}

#[cfg(test)]
mod tests {
    use super::super::test_tree::append_child;
    use super::super::test_tree::character_data;
    use super::super::test_tree::document_core;
    use super::super::test_tree::node;
    use super::super::test_tree::set_document;
    use super::*;
    use RelativeBoundaryPointPosition::*;

    fn range_core(start: (Node<'_>, u32), end: (Node<'_>, u32)) -> RangeCore {
        RangeCore::new((start.0.pointer(), start.1), (end.0.pointer(), end.1), 0)
    }

    /// Makes each of `ranges` a live range of `document`, in order. The ranges live for the rest of the process.
    fn live_ranges<'a>(document: Node<'_>, ranges: &[((Node<'_>, u32), (Node<'_>, u32))]) -> Vec<&'a RangeCore> {
        ranges
            .iter()
            .map(|&(start, end)| {
                let range: &LiveRangeCore = Box::leak(Box::new(LiveRangeCore {
                    range: range_core(start, end),
                    owner_document: NodeMember::new(document.pointer()),
                }));
                let cell = NonNull::from(range);
                // SAFETY: The range lives for the rest of the process, and nothing reads the set.
                unsafe { document_core(document).live_ranges().add(cell.cast(), cell.cast()) };
                &range.range
            })
            .collect()
    }

    fn start_of<'a>(main_thread: &'a MainThread<'_>, range: &RangeCore) -> (Node<'a>, u32) {
        range.start(main_thread)
    }

    fn end_of<'a>(main_thread: &'a MainThread<'_>, range: &RangeCore) -> (Node<'a>, u32) {
        range.end(main_thread)
    }

    /// The nodes of a document with this tree, in tree order, each of which has the document as its node document:
    ///
    /// ```text
    /// document
    ///   doctype
    ///   html
    ///     head
    ///       title
    ///         text "hello"
    ///     body
    ///       comment "abc"
    /// ```
    fn document<'a>(main_thread: &'a MainThread<'_>) -> [Node<'a>; 8] {
        let new = |node_type| node(main_thread, node_type);
        let nodes = [
            new(NodeType::DOCUMENT_NODE),
            new(NodeType::DOCUMENT_TYPE_NODE),
            new(NodeType::ELEMENT_NODE),
            new(NodeType::ELEMENT_NODE),
            new(NodeType::ELEMENT_NODE),
            character_data(main_thread, NodeType::TEXT_NODE, "hello"),
            new(NodeType::ELEMENT_NODE),
            character_data(main_thread, NodeType::COMMENT_NODE, "abc"),
        ];
        let [document, doctype, html, head, title, text, body, comment] = nodes;
        append_child(title, text);
        append_child(head, title);
        append_child(html, head);
        append_child(body, comment);
        append_child(html, body);
        append_child(document, doctype);
        append_child(document, html);
        for node in &nodes[1..] {
            set_document(*node, document);
        }
        nodes
    }

    #[test]
    fn boundary_points_compare_in_tree_order() {
        let main_thread = MainThread::for_test();
        let [document, _, html, head, _, text, body, comment] = document(&main_thread);
        let position = |a, b| position_of_boundary_point(a, b);

        assert_eq!(position((html, 1), (html, 1)), Equal);
        assert_eq!(position((html, 0), (html, 1)), Before);
        assert_eq!(position((html, 2), (html, 1)), After);
        assert_eq!(position((head, 0), (html, 0)), After);
        assert_eq!(position((html, 0), (head, 0)), Before);
        assert_eq!(position((html, 1), (head, 1)), After);
        assert_eq!(position((html, 2), (comment, 0)), After);
        assert_eq!(position((html, 1), (comment, 3)), Before);
        assert_eq!(position((text, 5), (comment, 0)), Before);
        assert_eq!(position((comment, 0), (text, 5)), After);
        assert_eq!(position((document, 1), (body, 0)), Before);
        assert_eq!(position((document, 2), (body, 0)), After);
    }

    #[test]
    fn node_length_counts_data_or_children() {
        let main_thread = MainThread::for_test();
        let [document, doctype, html, _, title, text, body, comment] = document(&main_thread);
        assert_eq!(document.length(), 2);
        assert_eq!(doctype.length(), 0);
        assert_eq!(html.length(), 2);
        assert_eq!(title.length(), 1);
        assert_eq!(text.length(), 5);
        assert_eq!(body.length(), 1);
        assert_eq!(comment.length(), 3);
    }

    #[test]
    fn insertion_moves_boundary_points_past_the_child() {
        let main_thread = MainThread::for_test();
        let [document, _, html, head, _, _, body, _] = document(&main_thread);
        let [before, after] = live_ranges(document, &[((html, 1), (html, 1)), ((html, 0), (html, 2))])[..] else {
            unreachable!()
        };

        adjust_live_ranges_for_insertion(&main_thread, NodeRef::from(html), NodeRef::from(body), 3);
        assert_eq!(start_of(&main_thread, before), (html, 1));
        assert_eq!(end_of(&main_thread, before), (html, 1));
        assert_eq!(start_of(&main_thread, after), (html, 0));
        assert_eq!(end_of(&main_thread, after), (html, 5));

        adjust_live_ranges_for_insertion(&main_thread, NodeRef::from(html), NodeRef::from(head), 1);
        assert_eq!(start_of(&main_thread, before), (html, 2));
        assert_eq!(start_of(&main_thread, after), (html, 0));
        assert_eq!(end_of(&main_thread, after), (html, 6));
    }

    #[test]
    fn pre_remove_steps_move_boundary_points_out_of_the_node() {
        let main_thread = MainThread::for_test();
        let [document, _, html, head, _, text, _, comment] = document(&main_thread);
        let [inside, after, elsewhere] = live_ranges(
            document,
            &[
                ((text, 1), (comment, 2)),
                ((html, 1), (html, 2)),
                ((comment, 0), (comment, 1)),
            ],
        )[..] else {
            unreachable!()
        };

        assert!(run_live_range_pre_remove_steps(&main_thread, head));
        assert_eq!(start_of(&main_thread, inside), (html, 0));
        assert_eq!(end_of(&main_thread, inside), (comment, 2));
        assert_eq!(inside.flags.get(), RANGE_BOUNDARY_POINT_SET_BY_MUTATION);
        assert_eq!(start_of(&main_thread, after), (html, 0));
        assert_eq!(end_of(&main_thread, after), (html, 1));
        assert_eq!(after.flags.get(), 0);
        assert_eq!(start_of(&main_thread, elsewhere), (comment, 0));
        assert_eq!(end_of(&main_thread, elsewhere), (comment, 1));

        assert!(!run_live_range_pre_remove_steps(&main_thread, text));
    }

    #[test]
    fn pre_remove_steps_for_all_children_collapse_onto_the_parent() {
        let main_thread = MainThread::for_test();
        let [document, _, html, _, title, text, _, comment] = document(&main_thread);
        let [inside, on_parent, outside] = live_ranges(
            document,
            &[
                ((text, 1), (comment, 2)),
                ((html, 1), (html, 2)),
                ((document, 1), (document, 2)),
            ],
        )[..] else {
            unreachable!()
        };

        assert!(run_live_range_pre_remove_steps_for_all_children(&main_thread, html));
        assert_eq!(start_of(&main_thread, inside), (html, 0));
        assert_eq!(end_of(&main_thread, inside), (html, 0));
        assert_eq!(start_of(&main_thread, on_parent), (html, 0));
        assert_eq!(end_of(&main_thread, on_parent), (html, 0));
        assert_eq!(on_parent.flags.get(), 0);
        assert_eq!(start_of(&main_thread, outside), (document, 1));
        assert_eq!(end_of(&main_thread, outside), (document, 2));

        assert!(!run_live_range_pre_remove_steps_for_all_children(&main_thread, title));
    }

    #[test]
    fn replacing_data_moves_boundary_points_in_the_node() {
        let main_thread = MainThread::for_test();
        let [document, _, _, _, title, text, _, _] = document(&main_thread);
        let [range, skipped, unaffected] = live_ranges(
            document,
            &[((text, 1), (text, 5)), ((text, 1), (text, 5)), ((text, 0), (title, 1))],
        )[..] else {
            unreachable!()
        };

        adjust_live_ranges_for_replaced_data(&main_thread, text, 0, 2, 3, Some(skipped));
        assert_eq!(start_of(&main_thread, range), (text, 0));
        assert_eq!(end_of(&main_thread, range), (text, 6));
        assert_eq!(start_of(&main_thread, skipped), (text, 1));
        assert_eq!(end_of(&main_thread, skipped), (text, 5));
        assert_eq!(start_of(&main_thread, unaffected), (text, 0));
        assert_eq!(end_of(&main_thread, unaffected), (title, 1));
    }

    #[test]
    fn splitting_a_text_node_moves_boundary_points_to_the_new_node() {
        let main_thread = MainThread::for_test();
        let [document, _, _, _, title, text, _, _] = document(&main_thread);
        let new_node = character_data(&main_thread, NodeType::TEXT_NODE, "llo");
        set_document(new_node, document);
        append_child(title, new_node);
        let [range, before] = live_ranges(document, &[((text, 3), (title, 1)), ((text, 1), (text, 2))])[..] else {
            unreachable!()
        };

        adjust_live_ranges_for_split_text(&main_thread, text, new_node, 2, title);
        assert_eq!(start_of(&main_thread, range), (new_node, 1));
        assert_eq!(end_of(&main_thread, range), (title, 2));
        assert_eq!(start_of(&main_thread, before), (text, 1));
        assert_eq!(end_of(&main_thread, before), (text, 2));
    }

    #[test]
    fn normalizing_moves_boundary_points_into_the_first_text_node() {
        let main_thread = MainThread::for_test();
        let [document, _, _, _, title, text, _, _] = document(&main_thread);
        let next = character_data(&main_thread, NodeType::TEXT_NODE, "cd");
        set_document(next, document);
        append_child(title, next);
        let [in_next, between] = live_ranges(document, &[((next, 1), (title, 2)), ((title, 1), (title, 1))])[..] else {
            unreachable!()
        };

        adjust_live_ranges_for_normalize(&main_thread, text, next, 5);
        assert_eq!(start_of(&main_thread, in_next), (text, 6));
        assert_eq!(end_of(&main_thread, in_next), (title, 2));
        assert_eq!(start_of(&main_thread, between), (text, 5));
        assert_eq!(end_of(&main_thread, between), (text, 5));
    }

    #[test]
    fn setting_the_start_or_end_keeps_the_range_ordered() {
        let main_thread = MainThread::for_test();
        let [document, doctype, html, _, _, text, body, _] = document(&main_thread);
        let range = range_core((html, 0), (html, 1));

        assert_eq!(
            set_the_start_or_end(&main_thread, &range, doctype, 0, StartOrEnd::Start),
            RangeException::InvalidNodeTypeError
        );
        assert_eq!(
            set_the_start_or_end(&main_thread, &range, html, 3, StartOrEnd::Start),
            RangeException::IndexSizeError
        );
        assert_eq!(range.start(&main_thread), (html, 0));
        assert_eq!(range.end(&main_thread), (html, 1));

        assert_eq!(
            set_the_start_or_end(&main_thread, &range, body, 0, StartOrEnd::Start),
            RangeException::None
        );
        assert_eq!(range.start(&main_thread), (body, 0));
        assert_eq!(range.end(&main_thread), (body, 0));

        assert_eq!(
            set_the_start_or_end(&main_thread, &range, text, 2, StartOrEnd::End),
            RangeException::None
        );
        assert_eq!(range.start(&main_thread), (text, 2));
        assert_eq!(range.end(&main_thread), (text, 2));

        assert_eq!(
            set_the_start_or_end(&main_thread, &range, document, 2, StartOrEnd::End),
            RangeException::None
        );
        assert_eq!(range.start(&main_thread), (text, 2));
        assert_eq!(range.end(&main_thread), (document, 2));

        let other_tree = node(&main_thread, NodeType::ELEMENT_NODE);
        assert_eq!(
            set_the_start_or_end(&main_thread, &range, other_tree, 0, StartOrEnd::End),
            RangeException::None
        );
        assert_eq!(range.start(&main_thread), (other_tree, 0));
        assert_eq!(range.end(&main_thread), (other_tree, 0));
    }

    #[test]
    fn range_methods_compare_against_the_boundary_points() {
        let main_thread = MainThread::for_test();
        let [document, doctype, html, head, title, text, body, comment] = document(&main_thread);
        let range = range_core((text, 2), (body, 1));
        let other = range_core((html, 1), (html, 2));
        let value = RangeComparison::value;
        let exception = RangeComparison::exception;

        assert_eq!(
            compare_boundary_points(&main_thread, &range, 4, &other),
            exception(RangeException::NotSupportedError)
        );
        let other_tree = range_core(
            (node(&main_thread, NodeType::ELEMENT_NODE), 0),
            (node(&main_thread, NodeType::ELEMENT_NODE), 0),
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &range, START_TO_START, &other_tree),
            exception(RangeException::WrongDocumentError)
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &range, START_TO_START, &other),
            value(-1)
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &range, START_TO_END, &other),
            value(1)
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &range, END_TO_END, &other),
            value(-1)
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &range, END_TO_START, &other),
            value(-1)
        );
        assert_eq!(
            compare_boundary_points(&main_thread, &other, END_TO_END, &other),
            value(0)
        );

        assert_eq!(get_the_common_ancestor(&main_thread, &range), html);
        assert_eq!(
            get_the_common_ancestor(&main_thread, &range_core((text, 0), (text, 1))),
            text
        );
        assert_eq!(
            get_the_common_ancestor(&main_thread, &range_core((title, 0), (text, 1))),
            title
        );

        assert_eq!(is_point_in_range(&main_thread, &range, text, 2), value(1));
        assert_eq!(is_point_in_range(&main_thread, &range, text, 1), value(0));
        assert_eq!(is_point_in_range(&main_thread, &range, comment, 3), value(1));
        assert_eq!(is_point_in_range(&main_thread, &range, document, 2), value(0));
        assert_eq!(
            is_point_in_range(&main_thread, &range, doctype, 0),
            exception(RangeException::InvalidNodeTypeError)
        );
        assert_eq!(
            is_point_in_range(&main_thread, &range, text, 6),
            exception(RangeException::IndexSizeError)
        );
        let detached = node(&main_thread, NodeType::ELEMENT_NODE);
        assert_eq!(is_point_in_range(&main_thread, &range, detached, 0), value(0));

        assert_eq!(compare_point(&main_thread, &range, head, 0), value(-1));
        assert_eq!(compare_point(&main_thread, &range, body, 0), value(0));
        assert_eq!(compare_point(&main_thread, &range, html, 2), value(1));
        assert_eq!(
            compare_point(&main_thread, &range, detached, 0),
            exception(RangeException::WrongDocumentError)
        );
        assert_eq!(
            compare_point(&main_thread, &range, text, 6),
            exception(RangeException::IndexSizeError)
        );

        assert!(intersects_node(&main_thread, &range, document));
        assert!(intersects_node(&main_thread, &range, head));
        assert!(intersects_node(&main_thread, &range, comment));
        assert!(intersects_node(&main_thread, &range, text));
        assert!(!intersects_node(&main_thread, &range, doctype));
        assert!(!intersects_node(&main_thread, &range, detached));
        assert!(!intersects_node(
            &main_thread,
            &range_core((body, 0), (body, 0)),
            comment
        ));
    }
}

// NB: The bindings keep a live range as a LiveRangeCore, whose start they read as a RangeCore.
const _: () = assert!(offset_of!(LiveRangeCore, range) == 0);

// NB: AbstractRange.cpp asserts the same layout of the struct it includes.
const _: () = assert!(size_of::<RangeCore>() == 20 && align_of::<RangeCore>() == 4);
const _: () = assert!(offset_of!(RangeCore, start_container) == 0);
const _: () = assert!(offset_of!(RangeCore, start_offset) == 4);
const _: () = assert!(offset_of!(RangeCore, end_container) == 8);
const _: () = assert!(offset_of!(RangeCore, end_offset) == 12);
const _: () = assert!(offset_of!(RangeCore, flags) == 16);
