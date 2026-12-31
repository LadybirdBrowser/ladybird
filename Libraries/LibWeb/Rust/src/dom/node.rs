/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Nodes as Rust reaches them: by following the compressed node pointers of the cores, on the main thread, which owns
//! the DOM.

use core::cell::UnsafeCell;
use core::hash::Hash;
use core::hash::Hasher;
use core::marker::PhantomData;
use core::marker::PhantomPinned;
use core::ptr::NonNull;

use super::blocking_wheel_handlers;
use super::editability::recompute_editable_subtree_flag;
use super::hooks;
use super::layout_invalidation::publish_dom_paint_facts;
use super::node_class::NodeClassId;
use super::node_core::CPP_NODE_STYLE_ARRIVAL_PENDING;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::NodeCore;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::pre_insert::is_text;
use super::prefix::CONTENT_EDITABLE_STATE_INHERIT;
use super::prefix::CharacterDataPrefix;
use super::prefix::DocumentFragmentPrefix;
use super::prefix::DocumentPrefix;
use super::prefix::NodePrefix;
use super::prefix::prefix_of;
use super::slots::is_slot;
use super::strings::StringField;
use super::tree_version::restart_tree_versions;
use crate::css::state_invalidation::invalidate_after_pseudo_class_state_change;
use crate::css::style::arrival_walk::record_shadow_root_connected;
use crate::css::style::arrivals::ElementInputChange;
use crate::css::style::arrivals::record_connected_node_waits_to_arrive;
use crate::css::style::arrivals::record_element_input_changed;
use crate::css::style::dom_inputs::record_element_emptiness_changed;
use crate::css::style::element_facts::ELEMENT_FACTS_CONSTRUCTION;
use crate::css::style::element_facts::record_element_facts;
use crate::css::style::input_types::StateFact;
use crate::css::style::tree::TreeScopeID;
use crate::html::focus::publish_is_in_focused_text_control;
use crate::html::focus::set_focus_changed_during_ongoing_navigation;
use crate::html::focus::unset_focused_area_as_it_is_removed;
use crate::html::text_control::is_text_control;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

/// This library's copy of LibGC's heap region base, which compressed cell pointers are offsets from. LibGC fills it in
/// through the GC::HeapRegionBaseCopyRegistration that Node.cpp makes of it, before any cell exists, and never changes
/// it after that.
///
/// NB: The copy has no C name, as the inlined decodes of the crates that call this one read it as well. C++ finds it
///     with rust_dom_heap_region_base_copy(), see node_interface.rs.
#[repr(transparent)]
struct HeapRegionBaseCopy(UnsafeCell<usize>);

// SAFETY: The copy is written once, before any node exists, and every read of it is for a node that the main thread
//         made since.
unsafe impl Sync for HeapRegionBaseCopy {}

// OPTIMIZATION: A copy of the base in this library, which a decode reads with one PC-relative load instead of a load of
//               js_heap_region_base's address from the GOT first.
static HEAP_REGION_BASE: HeapRegionBaseCopy = HeapRegionBaseCopy(UnsafeCell::new(0));

/// The address of this library's copy of the heap region base, which LibGC fills in.
pub(super) fn heap_region_base_copy() -> *mut usize {
    HEAP_REGION_BASE.0.get()
}

#[inline(always)]
pub(super) fn heap_region_base() -> usize {
    // SAFETY: Nothing writes the copy after the first node exists, see HeapRegionBaseCopy.
    unsafe { *HEAP_REGION_BASE.0.get() }
}

/// The start of the cell a node pointer names, decoded as GC::decompress_nonnull() decodes a compressed pointer, see
/// libgc_api::member::decompress().
#[inline(always)]
pub(super) fn decompress(pointer: NodePointer) -> NonNull<NodeCell> {
    let address = libgc_api::member::decompress(heap_region_base(), pointer.compressed());
    // SAFETY: A compressed pointer decodes to an address in the heap region, which is never null. The base is an exposed
    //         address of the region, whose provenance the cell's address takes.
    unsafe { NonNull::new_unchecked(core::ptr::with_exposed_provenance_mut(address)) }
}

/// The compressed pointer of a node: its offset into the heap region in units of the cell alignment.
#[inline(always)]
pub(super) fn compress(cell: &NodeCell) -> NodePointer {
    NodePointer::from_compressed(libgc_api::member::compress(
        heap_region_base(),
        core::ptr::from_ref(cell).addr(),
    ))
}

/// Sets the heap region base to that of a test arena.
///
/// # Safety
///
/// No node may exist yet, and no other thread may read the base until it synchronizes with this one.
#[cfg(test)]
pub(super) unsafe fn set_heap_region_base_for_test(base: usize) {
    // SAFETY: Guaranteed by the caller.
    unsafe { *HEAP_REGION_BASE.0.get() = base };
}

/// A DOM::Node as C++ allocates it: the start of the node's cell, which starts with a NodePrefix.
/// FFI entry points take and return nodes as references to it, which C++ sees as DOM::Node pointers.
#[repr(C)]
pub struct NodeCell {
    // NB: The cell's state changes behind shared references to it, so a reference to it must not let the compiler
    //     assume that the memory it leads to stays the same, which it would for a type without an UnsafeCell.
    _opaque: UnsafeCell<[u8; 0]>,
    // NB: C++ owns the cell, which Rust never moves, and which stays on the main thread.
    _owned_by_cpp: PhantomData<(*mut u8, PhantomPinned)>,
}

/// A node of the DOM, borrowed on the main thread for `'a`, during which the DOM does not change.
///
/// Only code holding a main thread token makes one, and the handle is neither Send nor Sync, so a node is never reached
/// from another thread. The nodes the handle's links lead to are borrowed for as long as the handle.
///
/// NB: The handle holds the start of the node's cell, which the conservative stack scan recognizes, rather than the
///     address of its core, which it does not.
#[derive(Clone, Copy)]
pub struct Node<'a> {
    cell: &'a NodeCell,
}

impl<'a> Node<'a> {
    /// The node `cell` is, as an FFI entry point that holds `main_thread` is handed it.
    ///
    /// # Safety
    ///
    /// `cell` must be a live node, and the DOM must not change for `'a`.
    #[inline(always)]
    pub(crate) unsafe fn from_cell(cell: &'a NodeCell, _main_thread: &'a MainThread<'_>) -> Self {
        Self { cell }
    }

    /// The node `pointer` names, as code holding `main_thread` reads it from a field of a cell that is no node.
    ///
    /// # Safety
    ///
    /// `pointer` must name a live node, and the DOM must not change for `'a`.
    #[inline(always)]
    pub(crate) unsafe fn from_pointer(pointer: NodePointer, _main_thread: &'a MainThread<'_>) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { Self::decode(pointer) }
    }

    /// # Safety
    ///
    /// `pointer` must name a node that lives for `'a`.
    #[inline(always)]
    unsafe fn decode(pointer: NodePointer) -> Self {
        let address =
            heap_region_base() + ((pointer.compressed() as usize) << libgc_api::member::COMPRESSED_POINTER_SHIFT);
        // SAFETY: A compressed pointer decodes to the start of the cell it names, which lives for 'a.
        Self {
            cell: unsafe { &*(address as *const NodeCell) },
        }
    }

    /// The node a link of this node names. The links of a node the DOM keeps alive name nodes it keeps alive.
    #[inline(always)]
    pub(super) fn follow(self, link: Option<NodePointer>) -> Option<Node<'a>> {
        // SAFETY: The DOM keeps this node, and so the nodes its links name, alive and unchanged for 'a.
        link.map(|pointer| unsafe { Self::decode(pointer) })
    }

    /// The node as C++ sees it.
    #[inline(always)]
    pub fn cell(self) -> &'a NodeCell {
        self.cell
    }

    #[inline(always)]
    pub fn core(self) -> &'a NodeCore {
        // SAFETY: Every node starts with a NodePrefix, which Node.h asserts.
        &unsafe { prefix_of::<NodePrefix, _>(self.cell) }.core
    }

    #[inline(always)]
    pub fn node_type(self) -> NodeType {
        self.core().node_type()
    }

    /// The class of the node, see node_class.rs.
    #[inline(always)]
    pub fn class_id(self) -> NodeClassId {
        // SAFETY: A node is a live event target for 'a.
        unsafe { NodeClassId::of_cell(self.cell as *const NodeCell) }
    }

    /// https://dom.spec.whatwg.org/#concept-element
    #[inline(always)]
    pub fn is_element(self) -> bool {
        self.node_type() == NodeType::ELEMENT_NODE
    }

    /// https://dom.spec.whatwg.org/#concept-shadow-root
    #[inline(always)]
    pub fn is_shadow_root(self) -> bool {
        self.class_id().is_a(NodeClassId::ShadowRoot)
    }

    /// https://dom.spec.whatwg.org/#concept-cd-data
    #[inline(always)]
    pub fn data(self) -> &'a StringField {
        assert!(matches!(
            self.node_type(),
            NodeType::TEXT_NODE
                | NodeType::CDATA_SECTION_NODE
                | NodeType::PROCESSING_INSTRUCTION_NODE
                | NodeType::COMMENT_NODE
        ));
        // SAFETY: Every CharacterData node starts with a CharacterDataPrefix.
        unsafe { prefix_of::<CharacterDataPrefix, _>(self.cell) }.core.data()
    }

    /// The compressed pointer that names the node.
    #[inline(always)]
    pub fn pointer(self) -> NodePointer {
        compress(self.cell)
    }

    /// https://dom.spec.whatwg.org/#concept-node-length
    pub fn length(self) -> usize {
        // To determine the length of a node node, run these steps:
        match self.node_type() {
            // 1. If node is a DocumentType or Attr node, then return 0.
            NodeType::DOCUMENT_TYPE_NODE | NodeType::ATTRIBUTE_NODE => 0,
            // 2. If node is a CharacterData node, then return node’s data’s length.
            NodeType::TEXT_NODE
            | NodeType::CDATA_SECTION_NODE
            | NodeType::PROCESSING_INSTRUCTION_NODE
            | NodeType::COMMENT_NODE => self.data().units().len(),
            // 3. Return the number of node’s children.
            _ => self.children().count(),
        }
    }

    /// The host of a DocumentFragment node, which DOM::DocumentFragment keeps in its core.
    /// https://dom.spec.whatwg.org/#concept-documentfragment-host
    #[inline(always)]
    pub fn host(self) -> Option<Node<'a>> {
        // NB: An element starts with its node, so the core names the host as a node.
        self.follow(self.fragment_core().host())
    }

    /// The style engine's number for the tree scope of a shadow root, which DOM::DocumentFragment keeps in its core.
    #[inline(always)]
    pub fn style_engine_tree_scope(self) -> TreeScopeID {
        assert!(self.is_shadow_root());
        self.fragment_core().style_engine_tree_scope()
    }

    /// The node's node document.
    /// https://dom.spec.whatwg.org/#concept-node-document
    #[inline(always)]
    pub fn document(self) -> Node<'a> {
        // SAFETY: A node the DOM keeps alive keeps its node document alive.
        unsafe { Self::decode(self.core().document()) }
    }

    #[inline(always)]
    pub fn document_core(self) -> &'a DocumentCore {
        // SAFETY: Every document starts with a DocumentPrefix, which Document.cpp asserts.
        unsafe { &prefix_of::<DocumentPrefix, _>(self.document().cell).core }
    }

    #[inline(always)]
    fn fragment_core(self) -> &'a DocumentFragmentCore {
        assert!(self.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE);
        // SAFETY: Every DocumentFragment starts with a DocumentFragmentPrefix.
        &unsafe { prefix_of::<DocumentFragmentPrefix, _>(self.cell) }.core
    }

    /// https://dom.spec.whatwg.org/#concept-tree-parent
    #[inline(always)]
    pub fn parent(self) -> Option<Node<'a>> {
        self.follow(self.core().parent())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-first-child
    #[inline(always)]
    pub fn first_child(self) -> Option<Node<'a>> {
        self.follow(self.core().first_child())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-last-child
    #[inline(always)]
    pub fn last_child(self) -> Option<Node<'a>> {
        self.follow(self.core().last_child())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-next-sibling
    #[inline(always)]
    pub fn next_sibling(self) -> Option<Node<'a>> {
        self.follow(self.core().next_sibling())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-previous-sibling
    #[inline(always)]
    pub fn previous_sibling(self) -> Option<Node<'a>> {
        self.follow(self.core().previous_sibling())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-root
    #[inline(always)]
    pub fn root(self) -> Node<'a> {
        // SAFETY: The DOM keeps this node, and so the root of its tree, alive and unchanged for 'a.
        unsafe { Self::decode(self.core().root()) }
    }
}

/// Two handles are equal exactly when they are the same node.
impl PartialEq for Node<'_> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.cell, other.cell)
    }
}

impl Eq for Node<'_> {}

impl Hash for Node<'_> {
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        core::ptr::hash(self.cell, state);
    }
}

impl core::fmt::Debug for Node<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "Node({:p}, {:?})", self.cell, self.node_type())
    }
}

/// https://dom.spec.whatwg.org/#concept-node-insert-ext
pub(super) fn insertion_steps(
    main_thread: &mut MayRunScript<'_>,
    inserted_node: NodeRef,
    subtree_insertion_root: Option<NodeRef>,
) {
    // NB: insert.rs sets the connected flag of a whole subtree before its insertion steps run. Where a
    //     SubtreeInsertionScope serves the insertion steps, it leaves out this call for text nodes, comments and plain
    //     HTML elements for which these steps have nothing to do, including the root. Keep
    //     connecting_character_data_insertion_steps_do_nothing() and connecting_element_insertion_steps_do_nothing()
    //     in steps.rs in sync with these steps.
    // OPTIMIZATION: The DOM's insertions into a connected parent run the insertion steps of the subtree they connect in
    //               a SubtreeInsertionScope, and the page hears of the change from the root of the subtree alone, which
    //               inserted_into_connected_children() in insert.rs tells it of before these steps run.
    //               What the page checks for a node below the root, it has checked for the root already:
    //               - Its scroll target is below the node only if it is below the root.
    //               - The node is not in the event path it took, which holds only nodes that were connected then, and
    //                 the shadow-including ancestors of each. The node has left the document since, and so has an
    //                 ancestor of it that was in the path, which the page heard of as it happened.
    //               - Its event target follows from the focused area and the body, and the page hears of any change
    //                 to either from the steps that make it.
    if inserted_node.is_connected() && subtree_insertion_root.is_none() {
        hooks::keyboard_scroll_dom_tree_changed(main_thread, inserted_node);
    }
    let parent = inserted_node.parent();
    let parent_element = parent.filter(|parent| parent.is_element());

    // OPTIMIZATION: A node that is not in an editable subtree stays out of one where its parent is not in one either,
    //               unless it is an HTML element whose contenteditable state can make it editable on its own. So the
    //               flag only needs computing where one of these says it can change.
    if inserted_node.core().is_in_editable_subtree()
        || parent.is_some_and(|parent| parent.core().is_in_editable_subtree())
        || inserted_node
            .html_element_prefix()
            .is_some_and(|prefix| prefix.content_editable_state() != CONTENT_EDITABLE_STATE_INHERIT)
    {
        recompute_editable_subtree_flag(main_thread, inserted_node);
    }
    blocking_wheel_handlers::derive_state_after_tree_change(main_thread, inserted_node);

    // OPTIMIZATION: The root of a subtree whose insertion steps a SubtreeInsertionScope serves was recorded as waiting
    //               to arrive as it connected, see inserted_into_connected_children() in insert.rs. Recording it again
    //               would note an arrival again, list the root again, and mark the path to it again, which changes
    //               nothing while it still waits to arrive, the style engine still notes arrivals and has no deferred
    //               geometry transaction to flush, and no children wait in a display:none subtree, which the root could
    //               release. Only a take-in clears the marks, and one since then has either taken the root in, which
    //               clears its own, or left children waiting.
    //               Under the same conditions of the style engine, recording a node whose parent is an element without
    //               an identity only notes an arrival again, as the node waits to arrive with its parent, and would
    //               only look further up for children waiting in a display:none subtree.
    let arrival_is_recorded = || {
        let waits_with_parent = parent_element.is_some_and(|parent| parent.style_node_id().is_none());
        let waits_as_root = subtree_insertion_root == Some(inserted_node)
            && inserted_node.cpp_flags().has(CPP_NODE_STYLE_ARRIVAL_PENDING);
        (waits_with_parent || waits_as_root) && inserted_node.document_core().arrivals_wait_with_parent_elements()
    };

    // The content an element clones into its shadow tree from its own insertion steps lands under a root that connects
    // only when this walk reaches it, so no subtree arrival covered it.
    let is_text = is_text(inserted_node.read(main_thread));
    if (is_text || inserted_node.is_element()) && inserted_node.style_node_id().is_none() && !arrival_is_recorded() {
        record_connected_node_waits_to_arrive(main_thread, inserted_node);
    }

    let has_element_with_auto_directionality = inserted_node.document_core().has_element_with_auto_directionality();
    if inserted_node.is_element() {
        if is_slot(inserted_node)
            && has_element_with_auto_directionality
            && let Some(parent) = parent_element
        {
            record_element_input_changed(main_thread, parent, ElementInputChange::TextUnder);
        }
    } else if inserted_node.is_shadow_root() {
        // The root gave up its place in the style tree when it disconnected, and the insertion steps reach it after its
        // host, so this is where it can retake it.
        record_shadow_root_connected(inserted_node);
    } else if let Some(parent) = parent_element {
        // A text or comment node connects no element, so no tree delta carries it. It still decides whether its parent
        // is empty, and `:empty` is about the parent.
        // OPTIMIZATION: Only a parent with a style node records it, which a parent that has just connected with this
        //               node does not have yet.
        if parent.style_node_id().is_some() {
            let counts_as_text = is_text && !inserted_node.read(main_thread).data().is_empty();
            record_element_emptiness_changed(main_thread, parent, inserted_node, false, counts_as_text);
        }

        // A dir=auto ancestor resolves its direction from the text under it, and this text is now part of that answer.
        // OPTIMIZATION: The call does nothing in a document that has never connected an element with auto
        //               directionality, which most are, so that is checked before the call.
        if is_text && has_element_with_auto_directionality {
            record_element_input_changed(main_thread, parent, ElementInputChange::TextUnder);
        }
    }

    // Inertness, editability and the wheel handler state are all inherited, so a node that arrives somewhere new holds
    // what its new place gives it.
    // NB: An element or text node takes its identity only as it arrives in the style engine, which publishes this and
    //     the focused text control state below again under that identity.
    if inserted_node.style_node_id().is_none() && inserted_node.node_type() != NodeType::DOCUMENT_NODE {
        return;
    }
    publish_dom_paint_facts(main_thread, inserted_node);

    // A node can also arrive in the shadow tree of a text control that is already focused, which is the one other
    // inherited state a row is built with. Only the nodes of the focused control's own shadow tree hold it.
    // OPTIMIZATION: Most nodes are in no shadow tree, which their root tells before the focused area is asked about.
    let root = inserted_node.root();
    if root.is_shadow_root()
        && let Some(focused_area) = inserted_node.document_core().focused_area()
        && root.host() == Some(focused_area)
        && is_text_control(&focused_area)
    {
        publish_is_in_focused_text_control(main_thread, inserted_node, true);
    }
}

/// https://dom.spec.whatwg.org/#concept-node-remove-ext
pub(super) fn removing_steps(
    tree: &mut TreeChange<'_, '_>,
    removed_node: NodeRef,
    old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    // The text is out of the tree now, so a dir=auto ancestor that was reading it resolves to something else. This has
    // to happen after the removal, unlike the emptiness the removal steps publish, because what a direction resolves to
    // cannot be stated without walking the text.
    // NB: The removal of a slot invalidates the same, and a Text node is never a slot. The node may have been adopted
    //     into another document during the removal, so the flag is read from the document of its old parent.
    if (is_text(removed_node.read(tree)) || is_slot(removed_node))
        && old_ancestor.is_element()
        && old_ancestor.is_connected()
        && old_ancestor.document_core().has_element_with_auto_directionality()
    {
        record_element_input_changed(tree, old_ancestor, ElementInputChange::TextUnder);
    }

    removed_node.core().set_is_connected(false);
    removed_node.core().set_in_editable_subtree(false);

    // The nodes of a shadow tree count the versions of their tree on the document while they are connected, and on their
    // shadow root otherwise. The shadow root has missed every change made in the meantime, so it starts over.
    if removed_node.is_shadow_root() {
        restart_tree_versions(tree, removed_node);
    }

    // https://html.spec.whatwg.org/multipage/infrastructure.html#dom-trees:concept-node-remove-ext
    // 1. Let document be removedNode's node document.
    let document = removed_node.document();

    // 2. If document's focused area is removedNode, then set document's focused area to document's viewport, and set
    //    document's relevant global object's navigation API's focus changed during ongoing navigation to false.
    if document.document_core().focused_area() == Some(removed_node) {
        // NB: The shadow hosts that had the focus as removedNode was in their shadow trees no longer have it, which the
        //     focused area no longer tells as it has left their trees.
        if old_root.is_shadow_root()
            && let Some(host) = old_root.host()
        {
            invalidate_after_pseudo_class_state_change(tree, StateFact::Focus, Some(host), None);
        }
        unset_focused_area_as_it_is_removed(tree, document);
        set_focus_changed_during_ongoing_navigation(tree, document, false);
    }
}

/// https://dom.spec.whatwg.org/#concept-node-move-ext
pub(super) fn moving_steps(tree: &mut TreeChange<'_, '_>, moved_node: NodeRef) {
    recompute_editable_subtree_flag(tree, moved_node);
    // NB: Whether an element is an editing host depends on its parent.
    if moved_node.is_element() {
        record_element_facts(tree, moved_node, ELEMENT_FACTS_CONSTRUCTION);
    }
    blocking_wheel_handlers::derive_state_after_tree_change(tree, moved_node);
    publish_dom_paint_facts(tree, moved_node);
}
