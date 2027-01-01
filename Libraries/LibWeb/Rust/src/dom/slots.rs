/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slots of shadow trees and the slottables assigned to them.
//! https://dom.spec.whatwg.org/#shadow-tree-slots
//!
//! A slot keeps its name and its two lists of nodes in a [`SlotCore`], the payload of its element (see
//! element_objects.rs), and a shadow root keeps its slot assignment and the slots of its tree in a [`ShadowRootCore`], which DOM::ShadowRoot embeds. The
//! lists are [`NodeListField`]s: buffers Rust allocates, grows and frees, which hold their nodes strongly. The cells that
//! embed them visit every node of them in place, as DOM::Event does the path in its core, so the nodes stay alive for
//! as long as a list names them, with no rooting and no weak references to clear.
//!
//! A slottable's name is the value of its slot attribute, or the empty string where it has none, which is what the
//! attribute change steps that keep it set it to. So it is read from the element's attribute list rather than kept.
//!
//! AD-HOC: Assigned nodes are recomputed lazily. Assigning a slot for a slottable, or unassigning it, sets its assigned
//!         slot at once, signals the slot change and marks the slot as needing assignment, and its assigned nodes are
//!         brought up to date the next time they are read, with SLOT_NEEDS_ASSIGNMENT telling which slots that is for.
//!         Every slottable child of a named shadow root's host is then assigned to the slot that finding a slot finds
//!         for it, so a slot's assigned nodes are the slottable children of the host assigned to it, which is how they
//!         are recomputed.
//!
//! What the slots' assignments mean for the style engine, layout, and the signal slots of the similar-origin window
//! agent is done only where an assignment changes.

use crate::css::style::arrival_walk::record_element_assigned_slot_changed;
use crate::css::style::arrivals::{ElementInputChange, record_element_input_changed};
use crate::css::style::scope_sheets::{STYLE_SCOPE_INITIAL_FLAGS, StyleScopeField};
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use core::cell::Cell;
use core::ops::ControlFlow;

use ak::Utf16StringUnits;
use hashbrown::HashSet;
use libgc_api::Trace;
use libgc_api::visitor::EdgeStores;

use super::anchor_name_map::AnchorNameMapField;
use super::attributes::fly_string_of;
use super::blocking_wheel_handlers;
use super::document_highlights;
use super::document_shadow_roots;
use super::document_shadow_roots::ShadowRootLinks;
use super::document_shadow_roots::ShadowRootList;
use super::element_objects::PayloadClass;
use super::element_objects::RustPayload;
use super::element_objects::payload_class;
use super::element_style::settle_animations_of_flat_tree_subtree;
use super::hooks;
use super::id_map::IdMapField;
use super::links;
use super::links::SubtreeRoots;
use super::mutation_observers;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeMember;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::raw_buffer::RawBuffer;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_node_list;
use super::rooted_nodes::with_rooted_nodes;
use super::shadow_root::core_of;
use super::strings::BorrowedString;
use super::strings::OptionalFlyStringField;
use super::strings::raw_strings_equal;
use super::strings::units_equal;
use super::trace::WrappableMember;
use crate::css::style::slot_assignment;
use crate::html::custom_element_registry::CustomElementRegistryMember;
use crate::html::inertness;
use crate::html::{document_accessibility, keyboard_scroll};
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// A list of nodes that the cell which embeds it holds strongly, laid out as C++ reads it: the nodes as GC::Member<Node>s
/// in a buffer Rust allocates, as many as the size, with room for the capacity. Only Rust writes it, and traces every
/// node of it as the cell's edges are visited. C++ has Rust free the buffer as it destroys the cell.
#[repr(transparent)]
pub struct NodeListField(RawBuffer<NodeMember>);

// SAFETY: Visits every node of the list in place.
unsafe impl Trace for NodeListField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        // SAFETY: The cell that embeds the list owns the buffer, which only the DOM algorithms grow, write and free
        //         while the cell lives, never a finalizer or sweep callback.
        unsafe { visitor.visit_owned_slots(self.pointers()) };
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: Every function that changes the list calls reserve_for_new_nodes(), but those that only take nodes
        //         out of it, which make no edge.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl NodeListField {
    /// A list that holds no nodes, and no buffer.
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self(RawBuffer::new())
    }

    #[cfg(test)]
    pub(crate) const fn new_for_test() -> Self {
        Self::new()
    }

    /// Makes room for `capacity` nodes, for the functions that put nodes into the list, and has the next minor collection
    /// visit the cell that embeds it. A list in memory that a cell owns outside the heap has no card, which its edge
    /// stores account for.
    #[inline(always)]
    fn reserve_for_new_nodes(&self, capacity: usize) {
        // SAFETY: A list in the heap is in a live cell of the heap of this thread, as it is borrowed.
        unsafe { libgc_api::member::remember(self) };
        self.0.reserve(capacity, 4);
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn capacity(&self) -> usize {
        self.0.capacity()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }

    /// The compressed pointers of the nodes, read for as long as the list is borrowed, during which nothing may call
    /// into C++.
    #[inline(always)]
    pub(crate) fn pointers(&self) -> &[NodeMember] {
        // SAFETY: Nothing grows or frees the buffer while the list is borrowed.
        unsafe { self.0.as_slice() }
    }

    /// The node at `index`.
    #[inline(always)]
    pub(crate) fn get(&self, index: usize) -> NodeRef {
        // SAFETY: The cell that embeds the list keeps the nodes it names alive.
        unsafe { NodeRef::from_member(&self.pointers()[index]) }.expect("a list of nodes holds no null")
    }

    pub(crate) fn position(&self, node: NodeRef) -> Option<usize> {
        let pointer = Some(node.pointer());
        self.pointers().iter().position(|member| member.get() == pointer)
    }

    #[inline(always)]
    pub(crate) fn contains(&self, node: NodeRef) -> bool {
        self.position(node).is_some()
    }

    /// Whether the list holds the nodes `pointers` names, in that order.
    pub(super) fn is_identical_to(&self, pointers: &[NodePointer]) -> bool {
        let members = self.pointers();
        members.len() == pointers.len()
            && members
                .iter()
                .zip(pointers)
                .all(|(member, &pointer)| member.get() == Some(pointer))
    }

    pub(crate) fn push(&self, node: NodeRef) {
        self.insert(self.len(), node);
    }

    pub(crate) fn insert(&self, index: usize, node: NodeRef) {
        let size = self.len();
        assert!(index <= size);
        self.reserve_for_new_nodes(size + 1);
        // SAFETY: The buffer has room for one more node past the `size` it holds, which move up by one from `index`.
        unsafe {
            let items = self.0.as_ptr();
            core::ptr::copy(items.add(index), items.add(index + 1), size - index);
            items.add(index).write(NodeMember::null());
            (*items.add(index)).set(Some(node.pointer()));
            self.0.set_len(size + 1);
        }
    }

    pub(crate) fn remove(&self, index: usize) {
        let size = self.len();
        assert!(index < size);
        // SAFETY: The buffer holds `size` nodes, which move down by one onto `index`.
        unsafe {
            let items = self.0.as_ptr();
            core::ptr::copy(items.add(index + 1), items.add(index), size - index - 1);
            self.0.set_len(size - 1);
        }
    }

    /// Removes every mention of `node`, and keeps the order of the others.
    pub(crate) fn remove_all(&self, node: NodeRef) {
        let removed = Some(node.pointer());
        let members = self.pointers();
        let mut kept = 0;
        for member in members {
            let pointer = member.get();
            if pointer != removed {
                members[kept].set(pointer);
                kept += 1;
            }
        }
        // SAFETY: The buffer holds at least the `kept` nodes that moved to its start.
        unsafe { self.0.set_len(kept) };
    }

    /// Removes the node at `index`, which the last node takes the place of.
    pub(crate) fn swap_remove(&self, index: usize) {
        let size = self.len();
        assert!(index < size);
        // SAFETY: The buffer holds `size` nodes, the last of which moves onto `index`.
        unsafe {
            let items = self.0.as_ptr();
            (*items.add(index)).set((*items.add(size - 1)).get());
            self.0.set_len(size - 1);
        }
    }

    /// Empties the list, which keeps its buffer.
    pub(crate) fn clear(&self) {
        self.0.clear();
    }

    /// Makes the list hold the nodes `pointers` names, in that order.
    pub(super) fn set_to(&self, pointers: &[NodePointer]) {
        self.0.clear();
        self.reserve_for_new_nodes(pointers.len());
        // SAFETY: The buffer has room for every node.
        unsafe {
            let items = self.0.as_ptr();
            for (index, &pointer) in pointers.iter().enumerate() {
                items.add(index).write(NodeMember::null());
                (*items.add(index)).set(Some(pointer));
            }
            self.0.set_len(pointers.len());
        }
    }

    /// Frees the buffer, which leaves the list empty.
    pub(crate) fn free(&self) {
        self.0.free();
    }
}

/// Whether the slot's assigned nodes are to be recomputed before they are read, see the module documentation.
pub const SLOT_NEEDS_ASSIGNMENT: u8 = 1 << 0;

/// The state of a slot, the payload of the element.
/// https://dom.spec.whatwg.org/#concept-slot
#[derive(Trace)]
#[repr(C)]
pub struct SlotCore {
    /// https://dom.spec.whatwg.org/#slot-name, with none for the empty string.
    name: OptionalFlyStringField,
    /// https://dom.spec.whatwg.org/#slot-assigned-nodes
    assigned_nodes: NodeListField,
    /// https://html.spec.whatwg.org/multipage/scripting.html#manually-assigned-nodes
    manually_assigned_nodes: NodeListField,
    /// The SLOT_* flags.
    flags: Cell<u8>,
}

impl SlotCore {
    #[inline(always)]
    pub fn name(&self) -> Utf16StringUnits<'_> {
        match self.name.get() {
            Some(name) => name.units(),
            None => Utf16StringUnits::Ascii(b""),
        }
    }

    #[inline(always)]
    pub(super) fn assigned_nodes(&self) -> &NodeListField {
        &self.assigned_nodes
    }

    #[inline(always)]
    pub(super) fn manually_assigned_nodes(&self) -> &NodeListField {
        &self.manually_assigned_nodes
    }
}

impl RustPayload for SlotCore {
    const NAME: &'static str = "HTMLSlotElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            name: OptionalFlyStringField::from_owned(None),
            assigned_nodes: NodeListField::new(),
            manually_assigned_nodes: NodeListField::new(),
            flags: Cell::new(0),
        }
    }

    /// Frees the buffers of the lists and the name, as LibGC destroys the slot. NB: This runs as the cell is swept,
    /// not as it is finalized, so that the finalizer of another dead cell can still read the lists.
    fn release(&self) {
        self.assigned_nodes.free();
        self.manually_assigned_nodes.free();
        // SAFETY: Nothing borrows the name of a slot that is being destroyed.
        drop(unsafe { self.name.replace(None) });
    }
}

/// The class of the slots, whose state is a SlotCore.
pub(crate) static PAYLOAD: PayloadClass = payload_class::<SlotCore>();

/// Whether a slot of the shadow tree has SLOT_NEEDS_ASSIGNMENT.
pub const SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT: u16 = 1 << 0;
/// https://dom.spec.whatwg.org/#shadowroot-delegates-focus
pub const SHADOW_ROOT_DELEGATES_FOCUS: u16 = 1 << 1;
/// https://dom.spec.whatwg.org/#shadowroot-available-to-element-internals
pub const SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS: u16 = 1 << 2;
/// https://dom.spec.whatwg.org/#shadowroot-declarative
pub const SHADOW_ROOT_DECLARATIVE: u16 = 1 << 3;
/// https://dom.spec.whatwg.org/#shadowroot-clonable
pub const SHADOW_ROOT_CLONABLE: u16 = 1 << 4;
/// https://dom.spec.whatwg.org/#shadowroot-serializable
pub const SHADOW_ROOT_SERIALIZABLE: u16 = 1 << 5;
/// https://dom.spec.whatwg.org/#shadowroot-keep-custom-element-registry-null
pub const SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL: u16 = 1 << 6;
/// Whether the shadow tree takes the style sheets of its document, as the tree an SVG `<use>` clones from it does.
pub const SHADOW_ROOT_USES_DOCUMENT_STYLE_SHEETS: u16 = 1 << 7;
/// Whether the shadow tree is one the user agent makes for its host, which script does not see.
pub const SHADOW_ROOT_IS_USER_AGENT_INTERNAL: u16 = 1 << 8;

/// The values of a shadow root's slot assignment, as C++'s Bindings::SlotAssignmentMode has them.
/// https://dom.spec.whatwg.org/#shadowroot-slot-assignment
pub const SLOT_ASSIGNMENT_MANUAL: u8 = 0;
pub const SLOT_ASSIGNMENT_NAMED: u8 = 1;

/// The state of a shadow root beyond that of every DocumentFragment, which C++ embeds in DOM::ShadowRoot as its only
/// storage of it.
/// https://dom.spec.whatwg.org/#concept-shadow-root
#[derive(Trace)]
#[repr(C)]
pub struct ShadowRootCore {
    /// The slots of the shadow tree, in tree order. While it has none, the tree has no slot, so it doubles as the
    /// shadow root's summary of whether it has any.
    slots: NodeListField,
    /// The slots of the shadow tree that need assignment, once each, in the order they came to, which the next flush
    /// brings up to date.
    slots_needing_assignment: NodeListField,
    /// The SHADOW_ROOT_* flags.
    flags: Cell<u16>,
    /// The flags of the style scope of the shadow root, see css/style/scope_sheets.rs.
    style_scope_flags: Cell<u16>,
    /// https://dom.spec.whatwg.org/#shadowroot-custom-element-registry
    custom_element_registry: CustomElementRegistryMember,
    /// https://dom.spec.whatwg.org/#shadowroot-slot-assignment, as SLOT_ASSIGNMENT_*.
    slot_assignment: Cell<u8>,
    /// The observable array of the adopted style sheets of the shadow root, or none where script did not ask for it,
    /// see Bindings/Rust/src/dom/adopted_style_sheets.rs.
    adopted_style_sheets: WrappableMember,
    /// The elements of the shadow tree by their IDs, while it is connected, see id_map.rs.
    #[gc(untraced = "the map holds its elements weakly")]
    ids: IdMapField,
    /// The style sheets of the shadow root, see css/style/scope_sheets.rs.
    style_scope: StyleScopeField,
    /// See document_shadow_roots.rs.
    #[gc(untraced = "a document holds its shadow roots weakly")]
    document_links: ShadowRootLinks,
    /// The anchor names of the shadow tree, see anchor_name_map.rs.
    anchor_names: AnchorNameMapField,
}

impl ShadowRootCore {
    /// The core of a new shadow root, whose shadow tree has no slots, and whose slot assignment is "named", as the
    /// constructor of DOM::ShadowRoot makes it.
    #[inline(always)]
    pub(crate) const fn new() -> Self {
        Self {
            slots: NodeListField::new(),
            slots_needing_assignment: NodeListField::new(),
            flags: Cell::new(0),
            style_scope_flags: Cell::new(STYLE_SCOPE_INITIAL_FLAGS),
            custom_element_registry: CustomElementRegistryMember::null(),
            slot_assignment: Cell::new(SLOT_ASSIGNMENT_NAMED),
            adopted_style_sheets: WrappableMember::null(),
            ids: IdMapField::empty(),
            style_scope: StyleScopeField::new(),
            document_links: ShadowRootLinks::new(),
            anchor_names: AnchorNameMapField::empty(),
        }
    }

    /// The core of a shadow root of a test tree, whose shadow tree has no slots, and whose slot assignment is "named".
    #[cfg(test)]
    pub(crate) const fn empty_for_test() -> Self {
        Self::new()
    }

    /// Frees the buffers of the core's lists of slots, and its map of elements by ID, as LibGC destroys the shadow
    /// root.
    ///
    /// # Safety
    ///
    /// The core must be that of a shadow root that is being destroyed, and nothing may read it after.
    pub(super) unsafe fn release(&self, main_thread: &mut MainThread<'_>) {
        self.style_scope.release();
        self.slots.free();
        self.slots_needing_assignment.free();
        self.ids.release(main_thread);
    }

    pub(crate) fn style_scope(&self) -> &StyleScopeField {
        &self.style_scope
    }

    pub(crate) fn style_scope_flags(&self) -> &Cell<u16> {
        &self.style_scope_flags
    }

    pub(super) fn anchor_names(&self) -> &AnchorNameMapField {
        &self.anchor_names
    }

    pub(super) fn document_links(&self) -> &ShadowRootLinks {
        &self.document_links
    }

    pub(crate) fn adopted_style_sheets(&self) -> &WrappableMember {
        &self.adopted_style_sheets
    }

    /// The field of the custom element registry of the shadow root.
    #[inline(always)]
    pub(crate) fn custom_element_registry(&self) -> &CustomElementRegistryMember {
        &self.custom_element_registry
    }

    /// The SHADOW_ROOT_* flags.
    #[inline(always)]
    pub(super) fn flags(&self) -> u16 {
        self.flags.get()
    }

    #[inline(always)]
    pub(crate) fn add_flags(&self, flags: u16) {
        self.flags.set(self.flags.get() | flags);
    }

    #[inline(always)]
    pub(super) fn remove_flags(&self, flags: u16) {
        self.flags.set(self.flags.get() & !flags);
    }

    /// The slot assignment, as SLOT_ASSIGNMENT_*.
    #[inline(always)]
    pub(super) fn slot_assignment(&self) -> u8 {
        self.slot_assignment.get()
    }

    #[inline(always)]
    pub(super) fn set_slot_assignment(&self, slot_assignment: u8) {
        self.slot_assignment.set(slot_assignment);
    }

    #[inline(always)]
    pub(super) fn slots(&self) -> &NodeListField {
        &self.slots
    }

    #[inline(always)]
    pub(super) fn ids(&self) -> &IdMapField {
        &self.ids
    }

    #[inline(always)]
    pub(super) fn is_manual(&self) -> bool {
        self.slot_assignment.get() == SLOT_ASSIGNMENT_MANUAL
    }
}

/// Has the next style update settle the animations of `element`, which terminate or resume where its slot leaves or
/// takes it out of a `display: none` subtree. An assignment can go through no slot on its way to another.
pub(super) fn note_assigned_slot_changed(element: NodeRef) {
    // NB: What is not connected has no animations to settle: it starts them as it connects, with its slot as it is then.
    if element.is_connected() {
        element
            .document_core()
            .elements_whose_assigned_slot_changed()
            .push(element);
    }
}

pub(super) fn forget_assigned_slot_change(document: NodeRef, element: NodeRef) {
    let core = document.document_core();
    for noted in [
        core.elements_whose_assigned_slot_changed(),
        core.elements_whose_assigned_slot_change_flew_past(),
    ] {
        noted.remove_all(element);
    }
}

pub(crate) fn has_noted_assigned_slot_changes(document: NodeRef) -> bool {
    !document
        .document_core()
        .elements_whose_assigned_slot_changed()
        .is_empty()
}

/// Leaves the changes that a style update of `document` which flies knows of to the drain of its reactions.
pub(crate) fn note_style_update_flew_past_assigned_slot_changes(document: NodeRef) {
    let core = document.document_core();
    let noted = core.elements_whose_assigned_slot_changed();
    for index in 0..noted.len() {
        core.elements_whose_assigned_slot_change_flew_past()
            .push(noted.get(index));
    }
    noted.clear();
}

pub(crate) fn settle_animations_after_assigned_slot_changes(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    read: &BegunRead,
    flew_past: bool,
) {
    let core = document.document_core();
    let noted = match flew_past {
        true => core.elements_whose_assigned_slot_change_flew_past(),
        false => core.elements_whose_assigned_slot_changed(),
    };
    if noted.is_empty() {
        return;
    }
    with_rooted_nodes(main_thread, |main_thread, elements| {
        for index in 0..noted.len() {
            elements.push(noted.get(index));
        }
        noted.clear();
        for index in 0..elements.len() {
            let element = elements.get(index);
            // NB: Leaving took the animations of what left along.
            if element.is_connected() {
                settle_animations_of_flat_tree_subtree(main_thread, read, element);
            }
        }
    });
}

/// Has `slottable`'s assigned slot go from `old_slot` to `new_slot`, and its inertness follow.
fn assigned_slot_changed(
    main_thread: &mut MainThread<'_>,
    slottable: NodeRef,
    old_slot: Option<NodeRef>,
    new_slot: Option<NodeRef>,
) {
    keyboard_scroll::dom_tree_changed(slottable);
    slottable.set_assigned_slot(main_thread, new_slot);
    if slottable.document_core().may_have_blocking_wheel_event_listener() {
        blocking_wheel_handlers::update_state_for_subtree(main_thread, slottable);
    }
    if slottable.is_element() {
        note_assigned_slot_changed(slottable);
        record_element_assigned_slot_changed(main_thread, slottable, old_slot);
    }
    document_accessibility::assigned_slot_changed(main_thread, slottable, old_slot);
    inertness::update_inertness_after_assigned_slot_change(main_thread, slottable, old_slot, new_slot);
}

/// https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
fn manual_slot_assignment(slottable: NodeRef) -> Option<NodeRef> {
    let slot = rare_extras(slottable)?.rarer()?.manual_slot_assignment.get()?;
    // SAFETY: The extras of the slottable keep the slot alive.
    Some(unsafe { NodeRef::from_pointer(slot) })
}

/// https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
fn set_manual_slot_assignment(main_thread: &mut MainThread<'_>, slottable: NodeRef, slot: Option<NodeRef>) {
    // NB: A slottable without extras has no manual slot assignment.
    if slot.is_none() && manual_slot_assignment(slottable).is_none() {
        return;
    }
    ensure_rare_extras(main_thread, slottable)
        .ensure_rarer()
        .manual_slot_assignment
        .set(slot.map(NodeRef::pointer));
}

/// Whether `node` is a slot: an HTML slot element.
#[inline(always)]
pub(crate) fn is_slot(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::HTMLSlotElement)
}

/// https://dom.spec.whatwg.org/#concept-slotable
#[inline(always)]
fn is_slottable(node: NodeRef) -> bool {
    matches!(
        node.node_type(),
        NodeType::ELEMENT_NODE | NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
    )
}

pub(super) fn slot_core(slot: &NodeRef) -> &SlotCore {
    slot.slot_core().expect("a slot has a slot core")
}

/// Whether `shadow_root`, a shadow root, delegates focus.
/// https://dom.spec.whatwg.org/#shadowroot-delegates-focus
#[inline(always)]
pub(crate) fn delegates_focus(shadow_root: NodeRef) -> bool {
    core_of(&shadow_root).flags() & SHADOW_ROOT_DELEGATES_FOCUS != 0
}

#[inline(always)]
pub(crate) fn uses_document_style_sheets(shadow_root: NodeRef) -> bool {
    core_of(&shadow_root).flags() & SHADOW_ROOT_USES_DOCUMENT_STYLE_SHEETS != 0
}

pub(crate) fn set_uses_document_style_sheets(shadow_root: NodeRef, value: bool) {
    let core = core_of(&shadow_root);
    if value {
        core.add_flags(SHADOW_ROOT_USES_DOCUMENT_STYLE_SHEETS);
    } else {
        core.remove_flags(SHADOW_ROOT_USES_DOCUMENT_STYLE_SHEETS);
    }
}

/// The number of assigned nodes of `slot`, as they are, without bringing them up to date.
/// https://dom.spec.whatwg.org/#slot-assigned-nodes
#[inline(always)]
pub(crate) fn assigned_node_count(slot: NodeRef) -> usize {
    slot_core(&slot).assigned_nodes().len()
}

/// The assigned node of `slot` at `index`, which must be less than their number.
#[inline(always)]
pub(crate) fn assigned_node(slot: NodeRef, index: usize) -> NodeRef {
    slot_core(&slot).assigned_nodes().get(index)
}

/// https://dom.spec.whatwg.org/#slotable-name, which is the value of an element's slot attribute, or the empty string
/// where it has none, see the module documentation.
fn slottable_name(slottable: &NodeRef) -> Utf16StringUnits<'_> {
    if let Some(core) = slottable.element_core() {
        for attribute in core.attributes() {
            let name = attribute.name();
            if name.namespace().is_none() && matches!(name.local_name().units(), Utf16StringUnits::Ascii(b"slot")) {
                return attribute.value().units();
            }
        }
    }
    Utf16StringUnits::Ascii(b"")
}

/// https://dom.spec.whatwg.org/#find-a-slot
pub(super) fn find_a_slot(slottable: NodeRef, open: bool) -> Option<NodeRef> {
    // To find a slot, given a slottable slottable and an optional boolean open (default false):

    // 1. If slottable's parent is null, then return null.
    let parent = slottable.parent()?;

    // 2. Let shadow be slottable's parent's shadow root.
    // 3. If shadow is null, then return null.
    let shadow = parent.shadow_root()?;

    // 4. If open is true and shadow's mode is not "open", then return null.
    if open && shadow.is_closed_shadow_root() {
        return None;
    }

    // NB: The slots of the shadow tree are the slots in shadow's descendants, in tree order.
    let core = core_of(&shadow);
    let slots = core.slots();

    // 5. If shadow's slot assignment is "manual", then return the slot in shadow's descendants whose manually assigned
    //    nodes contains slottable, if any; otherwise null.
    if core.is_manual() {
        return (0..slots.len())
            .map(|index| slots.get(index))
            .find(|slot| slot_core(slot).manually_assigned_nodes().contains(slottable));
    }

    // 6. Return the first slot in tree order in shadow's descendants whose name is slottable's name, if any; otherwise
    //    null.
    first_slot_with_name(slots, slottable_name(&slottable))
}

fn first_slot_with_name(slots: &NodeListField, name: Utf16StringUnits<'_>) -> Option<NodeRef> {
    (0..slots.len())
        .map(|index| slots.get(index))
        .find(|slot| units_equal(slot_core(slot).name(), name))
}

/// https://dom.spec.whatwg.org/#find-slotables
///
/// Hands each node of the result to `append`, in order, until it asks to stop.
fn find_slottables(slot: NodeRef, mut append: impl FnMut(NodeRef) -> ControlFlow<()>) -> ControlFlow<()> {
    // To find slottables for a given slot slot:

    // 1. Let result be « ».

    // 2. Let root be slot's root.
    let root = slot.root();

    // 3. If root is not a shadow root, then return result.
    if !root.is_shadow_root() {
        return ControlFlow::Continue(());
    }

    // 4. Let host be root's host.
    let host = root.host().expect("a shadow root has a host");

    // 5. If root's slot assignment is "manual":
    let core = core_of(&root);
    if core.is_manual() {
        // 1. For each slottable slottable of slot's manually assigned nodes, if slottable's parent is host, append
        //    slottable to result.
        let manually_assigned_nodes = slot_core(&slot).manually_assigned_nodes();
        for index in 0..manually_assigned_nodes.len() {
            let slottable = manually_assigned_nodes.get(index);
            if slottable.parent() == Some(host) {
                append(slottable)?;
            }
        }
    }
    // 6. Otherwise, for each slottable child slottable of host, in tree order:
    else {
        let mut child = host.first_child();
        // OPTIMIZATION: Every child looks in the same shadow tree, where only the first slot of a given name
        //               receives children. Check that once, then compare each child's name with the slot's.
        if child.is_none() || host.shadow_root() != Some(root) {
            return ControlFlow::Continue(());
        }
        let name = slot_core(&slot).name();
        if first_slot_with_name(core.slots(), name) != Some(slot) {
            return ControlFlow::Continue(());
        }
        while let Some(slottable) = child {
            child = slottable.next_sibling();
            if !is_slottable(slottable) {
                continue;
            }

            // 1. Let foundSlot be the result of finding a slot given slottable.
            // 2. If foundSlot is slot, then append slottable to result.
            if units_equal(slottable_name(&slottable), name) {
                append(slottable)?;
            }
        }
    }

    // 7. Return result.
    ControlFlow::Continue(())
}

/// https://dom.spec.whatwg.org/#find-flattened-slotables
fn find_flattened_slottables(slot: NodeRef, result: &mut RootedNodes<'_>) {
    // To find flattened slottables for a given slot slot:

    // 1. Let result be « ».

    // 2. If slot's root is not a shadow root, then return result.
    if !slot.root().is_shadow_root() {
        return;
    }

    // 5. For each node of slottables:
    let mut for_each_node = |node: NodeRef| {
        // 1. If node is a slot whose root is a shadow root:
        if is_slot(node) && node.root().is_shadow_root() {
            // 1. Let temporaryResult be the result of finding flattened slottables given node.
            // 2. Append each slottable in temporaryResult, in order, to result.
            find_flattened_slottables(node, result);
        }
        // 2. Otherwise, append node to result.
        else {
            result.push(node);
        }
    };

    // 3. Let slottables be the result of finding slottables given slot.
    let mut slottables_is_empty = true;
    let _ = find_slottables(slot, |node| {
        slottables_is_empty = false;
        for_each_node(node);
        ControlFlow::Continue(())
    });

    // 4. If slottables is the empty list, then append each slottable child of slot, in tree order, to slottables.
    if slottables_is_empty {
        let mut child = slot.first_child();
        while let Some(node) = child {
            child = node.next_sibling();
            if is_slottable(node) {
                for_each_node(node);
            }
        }
    }

    // 6. Return result.
}

/// AD-HOC: Brings the assigned nodes of `slot`, a slot of the shadow tree of `shadow_root`, up to date if it needs
///         assignment, see the module documentation, and publishes them to the style engine.
fn settle_slot(main_thread: &mut MainThread<'_>, slot: NodeRef, shadow_root: NodeRef) {
    let core = slot_core(&slot);
    if core.flags.get() & SLOT_NEEDS_ASSIGNMENT == 0 {
        return;
    }
    core.flags.set(core.flags.get() & !SLOT_NEEDS_ASSIGNMENT);

    // NB: The slottable children of the host assigned to the slot, which the tree keeps alive.
    let host = shadow_root.host().expect("a shadow root has a host");
    let mut assigned_nodes = Vec::new();
    let mut child = host.first_child();
    while let Some(node) = child {
        child = node.next_sibling();
        if is_slottable(node) && node.assigned_slot() == Some(slot) {
            assigned_nodes.push(node.pointer());
        }
    }
    if !core.assigned_nodes().is_identical_to(&assigned_nodes) {
        core.assigned_nodes().set_to(&assigned_nodes);
    }
    if slot.core().style_node_id().is_some() {
        slot_assignment::record_slot_assignment_changed(main_thread, slot);
    }
}

/// AD-HOC: Brings the assigned nodes of every slot of the shadow tree of `shadow_root` that needs assignment up to
///         date, see the module documentation.
pub(crate) fn assign_slottables_if_needed(main_thread: &mut MainThread<'_>, shadow_root: NodeRef) {
    let core = core_of(&shadow_root);
    if core.flags.get() & SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT == 0 {
        return;
    }
    core.flags
        .set(core.flags.get() & !SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT);
    document_shadow_roots::remove(
        shadow_root.document(),
        ShadowRootList::NeedingSlotAssignment,
        shadow_root,
    );
    // NB: The list holds its slots strongly while they are settled, and is emptied once all are.
    let mut index = 0;
    while index < core_of(&shadow_root).slots_needing_assignment.len() {
        let slot = core_of(&shadow_root).slots_needing_assignment.get(index);
        // NB: Removing a slot from the shadow tree settles the slots of the tree, while the slot is still among them.
        settle_slot(main_thread, slot, shadow_root);
        index += 1;
    }
    core_of(&shadow_root).slots_needing_assignment.set_to(&[]);
}

/// AD-HOC: Brings the assigned nodes of `slot` up to date, see the module documentation.
pub(crate) fn assign_slottables_of_slot_if_needed(main_thread: &mut MainThread<'_>, slot: NodeRef) {
    let root = slot.root();
    if root.is_shadow_root() {
        assign_slottables_if_needed(main_thread, root);
    }
}

/// AD-HOC: Has the assigned nodes of `slot`, a slot of the shadow tree of `shadow_root`, recomputed before they are
///         next read, see the module documentation.
fn set_needs_assignment(slot: NodeRef, shadow_root: NodeRef) {
    let core = slot_core(&slot);
    core.flags.set(core.flags.get() | SLOT_NEEDS_ASSIGNMENT);
    let core = core_of(&shadow_root);
    if !core.slots_needing_assignment.contains(slot) {
        core.slots_needing_assignment.push(slot);
    }
    if core.flags.get() & SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT == 0 {
        core.flags
            .set(core.flags.get() | SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT);
        document_shadow_roots::append(
            shadow_root.document(),
            ShadowRootList::NeedingSlotAssignment,
            shadow_root,
        );
    }
}

/// https://dom.spec.whatwg.org/#assign-slotables
pub(super) fn assign_slottables(main_thread: &mut MainThread<'_>, slot: NodeRef) {
    // AD-HOC: Assigned nodes are recomputed lazily, so the slot's are brought up to date first.
    let root = slot.root();
    if root.is_shadow_root() {
        settle_slot(main_thread, slot, root);
    }

    // To assign slottables for a slot slot:

    // 1. Let slottables be the result of finding slottables for slot.
    // NB: The slottables are children of the host, which the tree keeps alive, and the callbacks below change no tree.
    //     So the list holds their compressed pointers on the heap, where the collector does not look for them.
    let mut slottables = Vec::new();
    let _ = find_slottables(slot, |slottable| {
        slottables.push(slottable.pointer());
        ControlFlow::Continue(())
    });

    // 2. If slottables and slot's assigned nodes are not identical, then run signal a slot change for slot.
    let assignment_changed = !slot_core(&slot).assigned_nodes().is_identical_to(&slottables);
    if assignment_changed {
        // AD-HOC: The slottables that are no longer assigned to slot have their assigned slot cleared, before the new
        //         ones have theirs set, to avoid stale references during style computation. Assigning slottables for a
        //         tree can already have moved one of them to another slot, which slot must not overwrite.
        // NB: A slottable is among the slottables exactly when finding a slot given it finds slot and its parent is
        //     the host, so that is asked of each rather than searching the list.
        let mut index = 0;
        while index < slot_core(&slot).assigned_nodes().len() {
            let old_slottable = slot_core(&slot).assigned_nodes().get(index);
            index += 1;
            if old_slottable.assigned_slot() != Some(slot) {
                continue;
            }
            let still_assigned = root.is_shadow_root()
                && old_slottable.parent() == root.host()
                && find_a_slot(old_slottable, false) == Some(slot);
            if !still_assigned {
                assigned_slot_changed(main_thread, old_slottable, Some(slot), None);
            }
        }

        // 4. For each slottable of slottables: set slottable's assigned slot to slot.
        for &pointer in &slottables {
            // SAFETY: The slottable is a child of the host, which the tree keeps alive.
            let slottable = unsafe { NodeRef::from_pointer(pointer) };
            let old_slot = slottable.assigned_slot();
            if old_slot != Some(slot) {
                assigned_slot_changed(main_thread, slottable, old_slot, Some(slot));
            }
        }

        // 3. Set slot's assigned nodes to slottables.
        // NB: This comes last, after the old assigned nodes were read above.
        slot_core(&slot).assigned_nodes().set_to(&slottables);
    }

    // AD-HOC: The whole ordered list is published to the style engine, which only the list tells in what order the
    //         slot projects its slottables, and which Text nodes are among them. A changed assignment also invalidates
    //         the slot's layout and style.
    if assignment_changed {
        signal_a_slot_change(slot);
    }
    if slot.core().style_node_id().is_some() {
        slot_assignment::record_slot_assignment_changed(main_thread, slot);
    }
    if assignment_changed {
        document_accessibility::invalidate_node(main_thread, slot);
        slot_assignment_changed(main_thread, slot);
        document_highlights::slot_assignment_changed(main_thread, slot.document());
    }
}

/// https://dom.spec.whatwg.org/#assign-slotables-for-a-tree
#[inline(always)]
pub(super) fn assign_slottables_for_a_tree(main_thread: &mut MainThread<'_>, root: NodeRef) {
    // OPTIMIZATION: A slot whose root is not a shadow root finds no slottables, and has no assigned nodes either, as
    //               removing a node assigns slottables for each slot it takes out of a shadow tree. So assigning
    //               slottables for a tree that is no shadow tree changes nothing.
    if root.is_shadow_root() {
        assign_slottables_for_a_shadow_tree(main_thread, root);
    }
}

/// https://dom.spec.whatwg.org/#assign-slotables-for-a-tree, for `root`, a shadow root.
#[inline(never)]
fn assign_slottables_for_a_shadow_tree(main_thread: &mut MainThread<'_>, root: NodeRef) {
    // To assign slottables for a tree, given a node root, run assign slottables for each slot of root's inclusive
    // descendants, in tree order.
    // NB: The slots of a shadow tree are its shadow root's slots.
    let mut index = 0;
    while index < core_of(&root).slots().len() {
        let slot = core_of(&root).slots().get(index);
        assign_slottables(main_thread, slot);
        index += 1;
    }
}

/// Calls `callback` with each slot of `root`'s inclusive descendants, in tree order, as the callbacks it calls change no
/// tree.
fn for_each_slot_of_inclusive_descendants(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    mut callback: impl FnMut(&mut MainThread<'_>, NodeRef),
) {
    let mut current = Some(root);
    while let Some(node) = current {
        if is_slot(node) {
            callback(main_thread, node);
        }
        current = node.next_in_subtree(root);
    }
}

/// https://dom.spec.whatwg.org/#assign-a-slot
fn assign_a_slot(main_thread: &mut MainThread<'_>, slottable: NodeRef) {
    // To assign a slot, given a slottable slottable:

    // 1. Let slot be the result of finding a slot with slottable.
    let slot = find_a_slot(slottable, false);

    // 2. If slot is non-null, then run assign slottables for slot.
    let Some(slot) = slot else {
        return;
    };
    // AD-HOC: Assigned nodes are recomputed lazily.
    let old_slot = slottable.assigned_slot();
    change_assigned_slot(main_thread, slottable, slot, old_slot, Some(slot));
}

/// AD-HOC: Runs assign slottables for the assigned slot of `node`, if it is assigned, with assigned nodes recomputed
///         lazily.
#[inline(always)]
fn unassign_a_slot(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let Some(slot) = node.assigned_slot() else {
        return;
    };
    change_assigned_slot(main_thread, node, slot, Some(slot), None);
}

/// AD-HOC: What running assign slottables for `changed_slot` does when the only slottable whose assignment it changes
///         is `slottable`, whose assigned slot goes from `old_slot` to `new_slot`: in a named shadow tree, sets the
///         assigned slot at once, signals the slot change and has the assigned nodes recomputed when next read.
fn change_assigned_slot(
    main_thread: &mut MainThread<'_>,
    slottable: NodeRef,
    changed_slot: NodeRef,
    old_slot: Option<NodeRef>,
    new_slot: Option<NodeRef>,
) {
    // NB: Other children of the host can join a manual slot when slottable joins or leaves it.
    let shadow_root = changed_slot.root();
    if core_of(&shadow_root).is_manual() {
        assign_slottables(main_thread, changed_slot);
        return;
    }
    if old_slot == new_slot {
        return;
    }
    assigned_slot_changed(main_thread, slottable, old_slot, new_slot);
    set_needs_assignment(changed_slot, shadow_root);
    signal_a_slot_change(changed_slot);
    document_accessibility::invalidate_node(main_thread, changed_slot);
    slot_assignment_changed(main_thread, changed_slot);
    document_highlights::slot_assignment_changed(main_thread, changed_slot.document());
}

/// Invalidates the layout tree and the style that the changed assignment of `slot` changes, and tells whoever reads the
/// accessibility tree that it changed.
fn slot_assignment_changed(main_thread: &mut MainThread<'_>, slot: NodeRef) {
    set_needs_layout_tree_update(main_thread, slot, LayoutTreeUpdateReason::SlotAssignmentChange);
    record_element_input_changed(main_thread, slot, ElementInputChange::SlotAssignment);

    // AD-HOC: The accessibility tree follows the flat tree, which a slot change can change with no DOM mutation (a
    //         manual assignment, e.g.). So ask the client to rebuild the tree, as mutation_side_effects() does.
    hooks::accessibility_tree_changed(main_thread, slot);
}

/// https://dom.spec.whatwg.org/#signal-a-slot-change
fn signal_a_slot_change(slot: NodeRef) {
    // To signal a slot change, for a slot slot:
    // 1. Append slot to slot's relevant agent's signal slots.
    // 2. Queue a mutation observer microtask.
    // NB: The bindings, which keep the agent's signal slots, do both.
    (mutation_observers::hooks().signal_a_slot_change)(slot.cell());
}

/// Whether `slot`, a slot of the shadow tree of `shadow_root`, has no assigned nodes, which are brought up to date
/// first.
fn assigned_nodes_are_empty(main_thread: &mut MainThread<'_>, slot: NodeRef, shadow_root: NodeRef) -> bool {
    settle_slot(main_thread, slot, shadow_root);
    slot_core(&slot).assigned_nodes().is_empty()
}

/// Adds the slots of `node`'s inclusive descendants, which have just joined the shadow tree of `shadow_root`, to its
/// slots, in tree order. Answers whether there were any.
fn add_slots_of_subtree(main_thread: &mut MainThread<'_>, shadow_root: NodeRef, node: NodeRef) -> bool {
    let mut added_any = false;
    for_each_slot_of_inclusive_descendants(main_thread, node, |main_thread, slot| {
        if !added_any {
            // NB: The assigned nodes of the slots already there are brought up to date before the new ones can find
            //     slottables they had.
            assign_slottables_if_needed(main_thread, shadow_root);
            added_any = true;
        }
        let slots = core_of(&shadow_root).slots();
        let main_thread = &*main_thread;
        let slot_node = slot.read(main_thread);
        let follows_all = slots.is_empty() || slots.get(slots.len() - 1).read(main_thread).is_preceding(slot_node);
        if follows_all {
            slots.push(slot);
            return;
        }
        // NB: The first slot that follows the new one is where it goes.
        let (mut low, mut high) = (0, slots.len());
        while low < high {
            let middle = (low + high) / 2;
            if slots.get(middle).read(main_thread).is_preceding(slot_node) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        slots.insert(low, slot);
    });
    added_any
}

/// Steps 7.4 to 7.6 of inserting nodes, and steps 22 to 24 of moving a node, for `node`, which has just joined `parent`'s
/// children.
/// https://dom.spec.whatwg.org/#concept-node-insert
/// https://dom.spec.whatwg.org/#move
#[inline(always)]
pub(super) fn assign_slots_after_linking(
    tree: &mut TreeChange<'_, '_>,
    parent: NodeRef,
    node: NodeRef,
    roots: SubtreeRoots,
) {
    // Slots can read the entire subtree. An insertion still has to give the descendants
    // their new root. Check for slots on that walk, so a subtree without any needs no
    // second walk. A move has already set all the roots.
    let root = node.root();
    let mut may_have_slot = true;
    if roots == SubtreeRoots::RootOnly {
        if root.is_shadow_root() {
            may_have_slot = is_slot(node);
            links::set_descendant_roots(tree, node, |descendant| may_have_slot |= is_slot(descendant));
        } else {
            links::set_descendant_roots(tree, node, |_| {});
        }
    }

    // 4. If parent is a shadow host whose shadow root's slot assignment is "named" and node is a slottable, then
    //    assign a slot for node.
    if let Some(shadow_root) = parent.shadow_root()
        && !core_of(&shadow_root).is_manual()
        && is_slottable(node)
    {
        assign_a_slot(tree, node);
    }

    // 5. If parent's root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run
    //    signal a slot change for parent.
    let parent_root = parent.root();
    if parent_root.is_shadow_root() && is_slot(parent) && assigned_nodes_are_empty(tree, parent, parent_root) {
        signal_a_slot_change(parent);
    }

    // 6. Run assign slottables for a tree with node's root.
    if root.is_shadow_root() {
        // AD-HOC: The slots of the subtree join the slots of the shadow tree.
        let subtree_has_slot = may_have_slot && add_slots_of_subtree(tree, root, node);
        // OPTIMIZATION: Inserting into a named shadow tree only changes slot assignments when the subtree holds a slot.
        if !subtree_has_slot && !core_of(&root).is_manual() {
            return;
        }
    }
    assign_slottables_for_a_tree(tree, root);
}

/// Steps 8 to 10 of removing a node, and steps 14 to 16 of moving a node, for `node`, which has just left the children
/// of `parent`, whose root is `parent_root`.
/// https://dom.spec.whatwg.org/#concept-node-remove
/// https://dom.spec.whatwg.org/#move
#[inline(always)]
pub(super) fn assign_slots_after_unlinking(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    parent_root: NodeRef,
) {
    // 8. If node is assigned, then run assign slottables for node's assigned slot.
    // AD-HOC: Assigned nodes are recomputed lazily.
    unassign_a_slot(main_thread, node);

    if !parent_root.is_shadow_root() {
        // NB: Neither step does anything where parent's root is not a shadow root: no slot of a tree that is not a
        //     shadow tree has assigned nodes.
        return;
    }
    assign_slots_after_unlinking_from_shadow_tree(main_thread, node, parent, parent_root);
}

/// Steps 9 and 10 of removing a node, and steps 15 and 16 of moving a node, for `node`, which has just left the
/// children of `parent`, whose root is `parent_root`, a shadow root.
#[inline(never)]
fn assign_slots_after_unlinking_from_shadow_tree(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    parent_root: NodeRef,
) {
    // 9. If parent's root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then run
    //    signal a slot change for parent.
    if is_slot(parent) && assigned_nodes_are_empty(main_thread, parent, parent_root) {
        signal_a_slot_change(parent);
    }

    // 10. If node has an inclusive descendant that is a slot:
    // NB: The slots that have left the shadow tree are the ones whose root is now node.
    let slots_left = {
        let slots = core_of(&parent_root).slots();
        (0..slots.len()).any(|index| slots.get(index).root() == node)
    };
    if !slots_left {
        return;
    }
    // AD-HOC: The assigned nodes of every slot are brought up to date while the slots that left are still among the
    //         shadow tree's, which they then leave.
    assign_slottables_if_needed(main_thread, parent_root);
    let slots = core_of(&parent_root).slots();
    let mut index = 0;
    while index < slots.len() {
        if slots.get(index).root() == node {
            slots.remove(index);
        } else {
            index += 1;
        }
    }

    //     1. Run assign slottables for a tree with parent's root.
    assign_slottables_for_a_tree(main_thread, parent_root);

    //     2. Run assign slottables for a tree with node.
    // NB: Each slot of the subtree, whose root is not a shadow root, can still have assigned nodes.
    for_each_slot_of_inclusive_descendants(main_thread, node, assign_slottables);
}

/// Whether a name attribute change is to a slot's name rather than to a slottable's name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IsSlotName {
    No,
    Yes,
}

/// The attribute change steps that keep a slot's name, where `is_slot_name` says so, and a slottable's name otherwise,
/// for a change of the attribute without a namespace of `element` from `old_value` to `value`, the raw words of the
/// strings or none for null.
/// https://dom.spec.whatwg.org/#slot-name
/// https://dom.spec.whatwg.org/#slotable-name
#[inline(never)]
pub(super) fn run_name_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    is_slot_name: IsSlotName,
    old_value: Option<usize>,
    value: Option<usize>,
) {
    let is_empty = |value: usize| {
        // SAFETY: The caller borrows the values for the call.
        let string = unsafe { BorrowedString::from_raw(value) };
        string.units().is_empty()
    };
    // 1. If value is oldValue, then return.
    // 2. If value is null and oldValue is the empty string, then return.
    // 3. If value is the empty string and oldValue is null, then return.
    match (old_value, value) {
        (None, None) => return,
        // SAFETY: The caller borrows the values for the call.
        (Some(old_value), Some(value)) if unsafe { raw_strings_equal(old_value, value) } => return,
        (Some(old_value), None) if is_empty(old_value) => return,
        (None, Some(value)) if is_empty(value) => return,
        _ => {}
    }

    crate::css::style::sheet_input::flush_deferred_style_change_event(main_thread, element.document());
    if is_slot_name == IsSlotName::Yes {
        // 4. If value is null or the empty string, then set element's name to the empty string.
        // 5. Otherwise, set element's name to value.
        let name = value
            .filter(|&value| !is_empty(value))
            // SAFETY: The caller borrows the value for the call.
            .map(|value| fly_string_of(unsafe { BorrowedString::from_raw(value) }));
        // SAFETY: Nothing borrows the slot's name across the change.
        drop(unsafe { slot_core(&element).name.replace(name) });

        // 6. Run assign slottables for a tree with element's root.
        assign_slottables_for_a_tree(main_thread, element.root());
        return;
    }

    // 4. If value is null or the empty string, then set element's name to the empty string.
    // 5. Otherwise, set element's name to value.
    // NB: The name is read from the attribute, see the module documentation.

    // 6. If element is assigned, then run assign slottables for element's assigned slot.
    if let Some(assigned_slot) = element.assigned_slot() {
        assign_slottables(main_thread, assigned_slot);
    }

    // 7. Run assign a slot for element.
    assign_a_slot(main_thread, element);
}

/// Brings the assigned nodes of every slot of `document` up to date.
pub(crate) fn assign_slottables_of_document_if_needed(main_thread: &mut MainThread<'_>, document: NodeRef) {
    while let Some(shadow_root) = document_shadow_roots::first(document, ShadowRootList::NeedingSlotAssignment) {
        assign_slottables_if_needed(main_thread, shadow_root);
    }
}

/// The assigned slot of `text`, a Text node, for DOM::assigned_slot_for_node().
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_text_assigned_slot(text: EntryNode<'_>) -> *const NodeCell {
    let (_, text) = text.enter();
    text.assigned_slot()
        .map_or(core::ptr::null(), |slot| slot.cell() as *const NodeCell)
}

/// Whether finding slottables for `slot` finds any.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_slot_finds_slottables(slot: EntryNode<'_>) -> bool {
    let (_, slot) = slot.enter();
    slot_finds_slottables(slot)
}

/// Whether finding slottables for `slot` finds any.
/// https://dom.spec.whatwg.org/#find-slottables
pub(crate) fn slot_finds_slottables(slot: NodeRef) -> bool {
    find_slottables(slot, |_| ControlFlow::Break(())).is_break()
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assign
pub(crate) fn assign(main_thread: &mut MainThread<'_>, slot: NodeRef, nodes: &[NodeRef]) {
    // AD-HOC: Assigned nodes are recomputed lazily.
    // NB: This leaves the shadow root among those of its document that need slot assignment, which the next flush
    //     finds have none.
    let root = slot.root();
    if root.is_shadow_root() {
        assign_slottables_if_needed(main_thread, root);
    }

    // NB: A name that comes from content can come from the nodes assigned to a slot.
    document_accessibility::invalidate_node(main_thread, slot);

    // 1. For each node of this's manually assigned nodes, set node's manual slot assignment to null.
    let mut index = 0;
    while index < slot_core(&slot).manually_assigned_nodes().len() {
        let node = slot_core(&slot).manually_assigned_nodes().get(index);
        set_manual_slot_assignment(main_thread, node, None);
        index += 1;
    }

    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|nodes_set| {
            with_rooted_node_list(|roots_of_previous_slots| {
                assign_nodes(main_thread, slot, nodes, nodes_set, roots_of_previous_slots);
            });
        });
    }
}

/// Steps 2 to 5 of assign(), with `nodes_set` and `roots_of_previous_slots` empty.
fn assign_nodes(
    main_thread: &mut MainThread<'_>,
    slot: NodeRef,
    nodes: &[NodeRef],
    nodes_set: &mut RootedNodes<'_>,
    roots_of_previous_slots: &mut RootedNodes<'_>,
) {
    // 2. Let nodesSet be a new ordered set.
    let mut nodes_in_nodes_set = HashSet::with_capacity(nodes.len());

    // INTEROP: The spec only assigns slottables for this's root below, so a slot in another tree that loses a node
    //          to this slot keeps it as an assigned node and fires no slotchange event. Browsers also assign
    //          slottables for the trees of those slots, and so do we.

    // 3. For each node of nodes:
    for &node in nodes {
        // 1. If node's manual slot assignment refers to a slot, then remove node from that slot's manually assigned
        //    nodes.
        if let Some(previous_slot) = manual_slot_assignment(node) {
            let list = slot_core(&previous_slot).manually_assigned_nodes();
            if let Some(index) = list.position(node) {
                list.remove(index);
            }

            let previous_slot_root = previous_slot.root();
            if previous_slot_root != slot.root() && !roots_of_previous_slots.as_slice().contains(&previous_slot_root) {
                roots_of_previous_slots.push(previous_slot_root);
            }
        }

        // 2. Set node's manual slot assignment to this.
        set_manual_slot_assignment(main_thread, node, Some(slot));

        // 3. Append node to nodesSet.
        // NB: nodesSet is an ordered set, so a node that is already in it is not appended again.
        if nodes_in_nodes_set.insert(node.pointer().compressed()) {
            nodes_set.push(node);
        }
    }

    // 4. Set this's manually assigned nodes to nodesSet.
    let pointers: Vec<NodePointer> = nodes_set.as_slice().iter().map(|node| node.pointer()).collect();
    slot_core(&slot).manually_assigned_nodes().set_to(&pointers);

    // 5. Run assign slottables for a tree for this's root.
    assign_slottables_for_a_tree(main_thread, slot.root());

    // INTEROP: See roots_of_previous_slots above.
    for &previous_slot_root in roots_of_previous_slots.as_slice() {
        assign_slottables_for_a_tree(main_thread, previous_slot_root);
    }
}

/// The assigned nodes of `slot`, brought up to date first, or the result of finding flattened slottables for it where
/// `flatten` says so, each passed to `callback` in order, for the assignedNodes() and assignedElements() methods.
/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assignednodes
pub(crate) fn for_each_assigned_node(
    main_thread: &mut MainThread<'_>,
    slot: NodeRef,
    flatten: bool,
    mut callback: impl FnMut(NodeRef),
) {
    // 1. If options["flatten"] is false, then return this's assigned nodes.
    if !flatten {
        let root = slot.root();
        if root.is_shadow_root() {
            assign_slottables_if_needed(main_thread, root);
        }
        let list = slot_core(&slot).assigned_nodes();
        for index in 0..list.len() {
            callback(list.get(index));
        }
        return;
    }

    // 2. Return the result of finding flattened slottables with this.
    // SAFETY: The call is made on the main thread.
    unsafe {
        with_rooted_node_list(|result| {
            find_flattened_slottables(slot, result);
            for &node in result.as_slice() {
                callback(node);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::attr::NamedNodeMapCore;
    use super::super::node_core::NodeType;
    use super::super::prefix::ElementPrefix;
    use super::super::test_tree::node;
    use super::*;
    use crate::html::select::SelectCore;

    #[test]
    fn minor_collections_can_skip_the_cells_with_lists() {
        assert!(ElementPrefix::edge_stores().are_recorded());
        assert!(SlotCore::edge_stores().are_recorded());
        assert!(SelectCore::edge_stores().are_recorded());
        assert!(NamedNodeMapCore::edge_stores().are_recorded());
    }

    #[test]
    fn a_list_of_nodes_inserts_removes_and_compares_in_order() {
        let main_thread = MainThread::for_test();
        let [a, b, c] = [0; 3].map(|_| NodeRef::from(node(&main_thread, NodeType::ELEMENT_NODE)));
        let list = NodeListField::new_for_test();
        list.push(b);
        list.insert(0, a);
        list.push(c);
        assert_eq!([list.get(0), list.get(1), list.get(2)], [a, b, c]);
        assert!(list.is_identical_to(&[a.pointer(), b.pointer(), c.pointer()]));
        assert!(!list.is_identical_to(&[a.pointer(), c.pointer(), b.pointer()]));
        assert_eq!(list.position(c), Some(2));

        list.remove(1);
        assert!(list.is_identical_to(&[a.pointer(), c.pointer()]));
        assert!(!list.contains(b));

        list.set_to(&[c.pointer()]);
        assert!(list.is_identical_to(&[c.pointer()]));
        list.set_to(&[]);
        assert!(list.is_empty());
        list.free();
    }
}
