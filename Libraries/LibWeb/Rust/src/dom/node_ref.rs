/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Nodes as the code that changes the DOM holds them.
//!
//! A read handle, `Node<'a>`, lets the DOM not change for `'a`, which mutation code cannot promise: it changes the tree
//! itself, and it calls into C++, which allocates and can run script that changes the tree in any way. So mutation code
//! holds nodes as [`NodeRef`]s, which promise only that the node stays alive while the reference is held:
//!
//! - A `NodeRef` holds the start of the node's cell, which the conservative stack scan recognizes, so one in a local
//!   variable, an argument or a register keeps its node alive across an allocation. A collection that moves cells only
//!   runs when it does not scan the stack, and so never while Rust holds one.
//! - It reads every link from the node's core when asked, and keeps nothing it read: what it returns is the tree as it
//!   is at that moment.
//! - It derives the core's address from the cell's anew on every read, behind an empty assembly barrier, so the
//!   compiler keeps the cell's address live rather than the address of the core, which is in the middle of the cell
//!   and which the scan does not recognize.
//! - A link it follows is decoded as C++ decodes a GC::Member, behind the same barrier, so the compiler keeps the
//!   compressed pointer or the decoded address live, never the unshifted offset in between, which the scan does not
//!   recognize either.
//!
//! The rule for holding nodes: a `NodeRef` lives only on the stack. Mutation code never puts one in memory the
//! collector does not scan, such as a `Vec`, a `Box` or a `SmallVec` that may spill. It holds a list of nodes either as
//! a fixed array on its own stack, as a span of a C++ GC::RootVector<GC::Ref<DOM::Node>> that lives in a C++ frame
//! below the Rust code that reads it, which roots the nodes for as long as that frame does, or in a
//! [`RootedNodes`](super::rooted_nodes::RootedNodes) list, which a DOM::RootedNodeList in such a frame roots.
//!
//! A `NodeRef` is laid out as a GC::Ref<DOM::Node>, so a span of those reads as a slice of them. It is neither Send
//! nor Sync, so it stays on the main thread, which owns the DOM.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use super::attr::AttrCore;
use super::attr::NAMED_NODE_MAP_CORE_OFFSET;
use super::attr::NamedNodeMapCore;
use super::element_core::ElementCore;
use super::element_objects::HTMLElementObjectWithPayload;
use super::element_objects::RustPayload;
use super::element_objects::SVGElementObject;
use super::event_target::EventTargetRef;
use super::mutation_observers::RareDataField;
use super::node::Node;
use super::node::NodeCell;
use super::node::compress;
use super::node::decompress;
use super::node_class::NodeClassId;
use super::node_core::CPP_NODE_HAS_ASSIGNED_SLOT;
use super::node_core::CppNodeFlags;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::DocumentTypeCore;
use super::node_core::NodeCore;
use super::node_core::NodeMember;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_core::ProcessingInstructionCore;
use super::node_core::TreeVersions;
use super::node_objects::AttrObject;
use super::node_objects::DocumentObject;
use super::node_objects::DocumentTypeObject;
use super::node_objects::ProcessingInstructionObject;
use super::prefix::DocumentFragmentPrefix;
use super::prefix::DocumentPrefix;
use super::prefix::ElementPrefix;
use super::prefix::HTMLElementPrefix;
use super::prefix::NodePrefix;
use super::prefix::ShadowRootPrefix;
use super::prefix::prefix_of;
use super::rare_extras::ensure_text_extras;
use super::rare_extras::text_extras;
use super::slots::SHADOW_ROOT_IS_USER_AGENT_INTERNAL;
use super::slots::ShadowRootCore;
use super::slots::SlotCore;
use super::slots::is_slot;
use crate::animations::element_animations::{ElementAnimations, ElementAnimationsField};
use crate::css::style::tree::StyleNodeID;
use crate::stage::MainThread;
use crate::svg::svg_element::SvgElementState;

/// A node held by code that changes the DOM, valid across tree changes, allocation and script for as long as it is
/// held on the stack. See the module documentation for the rules it keeps.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NodeRef {
    // NB: NonNull makes the reference neither Send nor Sync.
    cell: NonNull<NodeCell>,
}

/// A node, as a function that crosses to C++ takes or returns it: C++ sees it as a raw pointer, which every ABI
/// passes and returns as C does, where a GC::Ref is a class that MSVC returns through a hidden pointer.
pub type RawNodeRef = NodeRef;

// SAFETY: A node reference is a pointer to the start of a live cell, which is never null.
unsafe impl libgc_api::CellPointer for NodeRef {
    #[inline(always)]
    fn cell_address(self) -> NonNull<core::ffi::c_void> {
        self.cell.cast()
    }
}

impl<'a> From<Node<'a>> for NodeRef {
    /// The node a read handle names, to hold beyond the read.
    #[inline(always)]
    fn from(node: Node<'a>) -> Self {
        Self {
            cell: NonNull::from(node.cell()),
        }
    }
}

impl NodeRef {
    /// The node `cell` is, as an FFI entry point that holds a main thread token is handed it.
    /// The reference to the cell shows that it is live, and the stack that holds the result keeps it alive from there.
    #[inline(always)]
    pub(crate) fn from_cell(cell: &NodeCell, _main_thread: &MainThread<'_>) -> Self {
        Self {
            cell: NonNull::from(cell),
        }
    }

    /// # Safety
    ///
    /// `pointer` must name a live node.
    #[inline(always)]
    unsafe fn decode(pointer: NodePointer) -> Self {
        Self {
            cell: decompress(pointer),
        }
    }

    /// The node whose cell starts at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be a live node, which the caller keeps alive for as long as the reference is held.
    #[inline(always)]
    pub(crate) unsafe fn from_cell_unchecked(cell: NonNull<NodeCell>) -> Self {
        Self { cell }
    }

    /// The node `pointer` names.
    ///
    /// # Safety
    ///
    /// `pointer` must name a live node, which the caller keeps alive for as long as the reference is held.
    #[inline(always)]
    pub(crate) unsafe fn from_pointer(pointer: NodePointer) -> Self {
        // SAFETY: Guaranteed by the caller.
        unsafe { Self::decode(pointer) }
    }

    /// The node a field of a cell that is no node holds, such as the root of a NodeIterator, or none if it is null.
    ///
    /// # Safety
    ///
    /// `member` must be a field of a live cell that keeps the node it names alive.
    #[inline(always)]
    pub unsafe fn from_member(member: &NodeMember) -> Option<NodeRef> {
        // SAFETY: Guaranteed by the caller.
        member.get().map(|pointer| unsafe { Self::decode(pointer) })
    }

    /// The compressed pointer that names the node, as links and GC::Member fields hold it.
    #[inline(always)]
    pub(crate) fn pointer(self) -> NodePointer {
        compress(self.cell())
    }

    #[inline(always)]
    fn follow(link: Option<NodePointer>) -> Option<NodeRef> {
        // SAFETY: The links of a live node name nodes it keeps alive.
        link.map(|pointer| unsafe { Self::decode(pointer) })
    }

    /// The node as a read handle, for as long as `main_thread` is borrowed, which keeps anything from changing the DOM.
    #[inline(always)]
    pub(crate) fn read<'a>(self, main_thread: &'a MainThread<'_>) -> Node<'a> {
        // SAFETY: The node is alive for as long as the reference is held, and the shared borrow of the main thread
        //         token keeps anything from changing the DOM for 'a.
        unsafe { Node::from_cell(&*self.cell.as_ptr(), main_thread) }
    }

    /// The node as C++ sees it, for as long as the reference is borrowed.
    #[inline(always)]
    pub fn cell(&self) -> &NodeCell {
        // SAFETY: The node is alive for as long as the reference is held.
        unsafe { self.cell.as_ref() }
    }

    /// The start of the cell, as an opaque value the compiler has to keep the held address live for.
    #[inline(always)]
    fn pinned_cell(&self) -> *const NodeCell {
        let mut address = self.cell.as_ptr() as usize;
        // SAFETY: The assembly is empty: it only has the compiler take the address in a register here, and give back a
        //         value it knows nothing about, which keeps it from deriving what it reads below from a value it kept
        //         from before.
        unsafe {
            core::arch::asm!(
                "/* {address} */",
                address = inout(reg) address,
                options(nomem, nostack, preserves_flags),
            );
        }
        core::ptr::with_exposed_provenance(address)
    }

    /// The node's slot in the node directory, or 0 where it has none, see node_directory.rs.
    #[inline(always)]
    pub(super) fn node_directory_slot(&self) -> &Cell<u32> {
        // SAFETY: Every node starts with a NodePrefix, which Node.h asserts, and the node is alive for as long as the
        //         reference is held.
        &unsafe { prefix_of::<NodePrefix, _>(self.pinned_cell()) }.node_directory_slot
    }

    /// The number of animations associated with the elements of the node's shadow-including inclusive subtree.
    #[inline(always)]
    pub(crate) fn associated_animation_count_in_subtree(&self) -> &Cell<u32> {
        // SAFETY: Every node starts with a NodePrefix, which Node.h asserts, and the node is alive for as long as the
        //         reference is held.
        &unsafe { prefix_of::<NodePrefix, _>(self.pinned_cell()) }.associated_animation_count_in_subtree
    }

    /// The node's rare data field, which C++ writes as it allocates the rare data.
    #[inline(always)]
    pub(crate) fn rare_data(&self) -> &RareDataField {
        // SAFETY: Every node starts with a NodePrefix, which Node.h asserts, and the node is alive for as long as the
        //         reference is held.
        &unsafe { prefix_of::<NodePrefix, _>(self.pinned_cell()) }.rare_data
    }

    /// The node's core, read for as long as the reference is borrowed, during which nothing may call into C++.
    #[inline(always)]
    pub(super) fn core(&self) -> &NodeCore {
        // SAFETY: Every node starts with a NodePrefix, which Node.h asserts, and the node is alive for as long as the
        //         reference is held.
        &unsafe { prefix_of::<NodePrefix, _>(self.pinned_cell()) }.core
    }

    #[inline(always)]
    pub fn node_type(self) -> NodeType {
        self.core().node_type()
    }

    /// The class of the node, see node_class.rs.
    #[inline(always)]
    pub fn class_id(self) -> NodeClassId {
        // SAFETY: The node is a live event target for as long as the reference is held.
        unsafe { NodeClassId::of_cell(self.pinned_cell()) }
    }

    pub(crate) fn as_host_pointer(self) -> NonNull<c_void> {
        self.cell.cast()
    }

    /// https://dom.spec.whatwg.org/#concept-element
    #[inline(always)]
    pub fn is_element(self) -> bool {
        self.node_type() == NodeType::ELEMENT_NODE
    }

    /// https://dom.spec.whatwg.org/#concept-document
    #[inline(always)]
    pub fn is_document(self) -> bool {
        self.node_type() == NodeType::DOCUMENT_NODE
    }

    /// https://dom.spec.whatwg.org/#concept-shadow-root
    #[inline(always)]
    pub fn is_shadow_root(self) -> bool {
        self.class_id().is_a(NodeClassId::ShadowRoot)
    }

    /// Whether the node is a shadow root whose mode is "closed".
    /// https://dom.spec.whatwg.org/#shadowroot-mode
    #[inline(always)]
    pub fn is_closed_shadow_root(self) -> bool {
        self.core().is_closed_shadow_root()
    }

    /// https://dom.spec.whatwg.org/#connected
    #[inline(always)]
    pub fn is_connected(self) -> bool {
        self.core().is_connected()
    }

    #[inline(always)]
    pub(crate) fn replace_is_source_in_picture(self, is_source_in_picture: bool) -> bool {
        self.core().replace_is_source_in_picture(is_source_in_picture)
    }

    /// https://dom.spec.whatwg.org/#concept-tree-parent
    #[inline(always)]
    pub fn parent(self) -> Option<NodeRef> {
        Self::follow(self.core().parent())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-child
    #[inline(always)]
    pub fn children(self) -> impl Iterator<Item = NodeRef> + Clone {
        core::iter::successors(self.first_child(), |child| child.next_sibling())
    }

    /// The first preceding sibling that is an element.
    #[inline(always)]
    pub(crate) fn previous_element_sibling(self) -> Option<NodeRef> {
        core::iter::successors(self.previous_sibling(), |sibling| sibling.previous_sibling())
            .find(|sibling| sibling.is_element())
    }

    /// The first following sibling that is an element.
    #[inline(always)]
    pub(crate) fn next_element_sibling(self) -> Option<NodeRef> {
        core::iter::successors(self.next_sibling(), |sibling| sibling.next_sibling())
            .find(|sibling| sibling.is_element())
    }

    /// The ancestors of this node, from its parent up.
    /// https://dom.spec.whatwg.org/#concept-tree-ancestor
    pub(crate) fn ancestors(self) -> impl Iterator<Item = NodeRef> {
        core::iter::successors(self.parent(), |node| node.parent())
    }

    /// This node and its ancestors, from the node up.
    /// https://dom.spec.whatwg.org/#concept-tree-inclusive-ancestor
    pub(crate) fn inclusive_ancestors(self) -> impl Iterator<Item = NodeRef> {
        core::iter::successors(Some(self), |node| node.parent())
    }

    /// The descendants of this node, in tree order.
    /// https://dom.spec.whatwg.org/#concept-tree-descendant
    pub(crate) fn descendants(self) -> impl Iterator<Item = NodeRef> {
        core::iter::successors(self.first_child(), move |node| node.next_in_subtree(self))
    }

    /// This node and its descendants, in tree order.
    /// https://dom.spec.whatwg.org/#concept-tree-inclusive-descendant
    pub(crate) fn inclusive_descendants(self) -> impl Iterator<Item = NodeRef> {
        core::iter::successors(Some(self), move |node| node.next_in_subtree(self))
    }

    /// https://dom.spec.whatwg.org/#concept-tree-first-child
    #[inline(always)]
    pub fn first_child(self) -> Option<NodeRef> {
        Self::follow(self.core().first_child())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-last-child
    #[inline(always)]
    pub fn last_child(self) -> Option<NodeRef> {
        Self::follow(self.core().last_child())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-next-sibling
    #[inline(always)]
    pub fn next_sibling(self) -> Option<NodeRef> {
        Self::follow(self.core().next_sibling())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-previous-sibling
    #[inline(always)]
    pub fn previous_sibling(self) -> Option<NodeRef> {
        Self::follow(self.core().previous_sibling())
    }

    /// https://dom.spec.whatwg.org/#concept-tree-ancestor
    pub fn is_ancestor_of(self, other: NodeRef) -> bool {
        core::iter::successors(other.parent(), |node| node.parent()).any(|node| node == self)
    }

    /// https://dom.spec.whatwg.org/#concept-tree-inclusive-ancestor
    pub fn is_inclusive_ancestor_of(self, other: NodeRef) -> bool {
        other == self || self.is_ancestor_of(other)
    }

    /// https://dom.spec.whatwg.org/#concept-tree-root
    #[inline(always)]
    pub fn root(self) -> NodeRef {
        // SAFETY: A live node keeps the root of its tree alive.
        unsafe { Self::decode(self.core().root()) }
    }

    /// https://dom.spec.whatwg.org/#concept-node-document
    #[inline(always)]
    pub fn document(self) -> NodeRef {
        // SAFETY: A live node keeps its node document alive.
        unsafe { Self::decode(self.core().document()) }
    }

    /// The element's core, read for as long as the reference is borrowed, during which nothing may call into C++, or
    /// none for a node that is no element.
    #[inline(always)]
    pub(crate) fn element_core(&self) -> Option<&ElementCore> {
        if !self.is_element() {
            return None;
        }
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts.
        Some(&unsafe { prefix_of::<ElementPrefix, _>(self.pinned_cell()) }.core)
    }

    /// The element's lists of its animations, read for as long as the reference is borrowed, during which nothing may
    /// call into C++, or none for a node that is no element or holds no animation yet.
    #[inline(always)]
    pub(crate) fn element_animations(&self) -> Option<&ElementAnimations> {
        // SAFETY: The element owns the lists that its field holds.
        self.element_animations_pointer()
            .map(|animations| unsafe { &*animations.as_ptr() })
    }

    pub(crate) fn element_animations_pointer(self) -> Option<NonNull<ElementAnimations>> {
        self.element_animations_field()?.get()
    }

    #[inline(always)]
    pub(crate) fn element_animations_field(&self) -> Option<&ElementAnimationsField> {
        if !self.is_element() {
            return None;
        }
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts.
        Some(&unsafe { prefix_of::<ElementPrefix, _>(self.pinned_cell()) }.animations)
    }

    /// The Attr node's core, read for as long as the reference is borrowed, during which nothing may call into C++, or
    /// none for a node that is no Attr node.
    #[inline(always)]
    pub(super) fn attr_core(&self) -> Option<&AttrCore> {
        if self.class_id() != NodeClassId::Attr {
            return None;
        }
        // SAFETY: Rust makes every Attr node as an AttrObject.
        Some(&unsafe { prefix_of::<AttrObject, _>(self.pinned_cell()) }.core)
    }

    /// The processing instruction's core, read for as long as the reference is borrowed, during which nothing may call
    /// into C++, or none for a node that is no processing instruction.
    #[inline(always)]
    pub(super) fn processing_instruction_core(&self) -> Option<&ProcessingInstructionCore> {
        if self.class_id() != NodeClassId::ProcessingInstruction {
            return None;
        }
        // SAFETY: Rust makes every processing instruction as a ProcessingInstructionObject.
        Some(&unsafe { prefix_of::<ProcessingInstructionObject, _>(self.pinned_cell()) }.core)
    }

    /// The doctype's core, read for as long as the reference is borrowed, during which nothing may call into C++, or
    /// none for a node that is no doctype.
    #[inline(always)]
    pub(super) fn document_type_core(&self) -> Option<&DocumentTypeCore> {
        if self.class_id() != NodeClassId::DocumentType {
            return None;
        }
        // SAFETY: Rust makes every doctype as a DocumentTypeObject.
        Some(&unsafe { prefix_of::<DocumentTypeObject, _>(self.pinned_cell()) }.core)
    }

    /// The start of the cell of the element's NamedNodeMap, or none for an element that has no map, or a node that is
    /// no element.
    #[inline(always)]
    pub(super) fn attribute_map_cell(&self) -> Option<NonNull<NodeCell>> {
        let compressed = self.element_core()?.data().attribute_map()?.get();
        // NB: A map is a cell like a node, which a compressed pointer names alike.
        Some(decompress(NodePointer::from_compressed(compressed)))
    }

    /// The core of the element's NamedNodeMap, read for as long as the reference is borrowed, during which nothing may
    /// call into C++, or none for an element that has no map, or a node that is no element.
    #[inline(always)]
    pub(super) fn attribute_map_core(&self) -> Option<&NamedNodeMapCore> {
        let compressed = self.element_core()?.data().attribute_map()?.get();
        // NB: A map is a cell like a node, which a compressed pointer names alike.
        let map = decompress(NodePointer::from_compressed(compressed));
        // SAFETY: An element keeps its map alive, which embeds its core NAMED_NODE_MAP_CORE_OFFSET bytes into its cell,
        //         which named_node_map.rs asserts.
        Some(unsafe {
            &*map
                .as_ptr()
                .cast_const()
                .byte_add(NAMED_NODE_MAP_CORE_OFFSET)
                .cast::<NamedNodeMapCore>()
        })
    }

    /// The version counters of the tree a document or a DocumentFragment heads, read for as long as the reference is
    /// borrowed, during which nothing may call into C++, or none for any other node, see tree_version.rs.
    #[inline(always)]
    pub(super) fn tree_versions(&self) -> Option<&TreeVersions> {
        match self.node_type() {
            NodeType::DOCUMENT_NODE => {
                // SAFETY: Every document starts with a DocumentPrefix, which Document.cpp asserts.
                Some(&unsafe { prefix_of::<DocumentPrefix, _>(self.pinned_cell()) }.tree_versions)
            }
            NodeType::DOCUMENT_FRAGMENT_NODE => {
                // SAFETY: Every DocumentFragment starts with a DocumentFragmentPrefix.
                Some(&unsafe { prefix_of::<DocumentFragmentPrefix, _>(self.pinned_cell()) }.tree_versions)
            }
            _ => None,
        }
    }

    /// https://dom.spec.whatwg.org/#concept-node-document
    #[inline(always)]
    pub(crate) fn document_object(&self) -> &DocumentObject {
        // SAFETY: A live node keeps its node document alive, and all document classes start with a DocumentObject.
        unsafe { prefix_of::<DocumentObject, _>(self.document().pinned_cell()) }
    }

    /// The core of the node's node document, read for as long as the reference is borrowed, during which nothing may
    /// call into C++.
    #[inline(always)]
    pub(crate) fn document_core(&self) -> &DocumentCore {
        // SAFETY: A live node keeps its node document alive.
        let document = unsafe { Self::decode(self.core().document()) };
        // SAFETY: Every document starts with a DocumentPrefix, which Document.cpp asserts, and the document lives for as
        //         long as the node, whose reference is borrowed.
        &unsafe { prefix_of::<DocumentPrefix, _>(document.pinned_cell()) }.core
    }

    /// Whether the style engine tracks the node, which it does for every connected node of a document whose tree it
    /// tracks.
    #[inline(always)]
    pub(crate) fn is_tracked_by_style_engine(self) -> bool {
        self.is_connected() && self.document_core().style_engine_host().is_some()
    }

    /// The Window of a document, which DOM::Document keeps in its core, or none.
    #[inline(always)]
    pub fn window(self) -> Option<EventTargetRef> {
        // SAFETY: A document keeps its Window alive.
        unsafe { EventTargetRef::from_member(self.document_core().window().as_event_target_member()) }
    }

    /// The relevant global object of a document, if that is a Window.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
    #[inline]
    pub(crate) fn relevant_window(self) -> Option<EventTargetRef> {
        // SAFETY: A document keeps its relevant global object alive.
        unsafe { EventTargetRef::from_member(self.document_core().relevant_global()) }.filter(EventTargetRef::is_window)
    }

    /// The shadow root of an element, which DOM::Element keeps in its core, or none for any other node.
    /// https://dom.spec.whatwg.org/#concept-element-shadow-root
    #[inline(always)]
    pub fn shadow_root(self) -> Option<NodeRef> {
        Self::follow(self.element_core()?.shadow_root())
    }

    /// The assigned slot of a slottable, an element or a Text node, or none for any other node.
    /// https://dom.spec.whatwg.org/#slotable-assigned-slot
    #[inline(always)]
    pub fn assigned_slot(self) -> Option<NodeRef> {
        if !self.cpp_flags().has(CPP_NODE_HAS_ASSIGNED_SLOT) {
            return None;
        }
        Self::follow(match self.element_core() {
            Some(core) => core.assigned_slot(),
            None => text_extras(self)?.core.assigned_slot(),
        })
    }

    /// Sets the assigned slot of this node, an element or a Text node.
    /// https://dom.spec.whatwg.org/#slotable-assigned-slot
    pub(super) fn set_assigned_slot(self, main_thread: &mut MainThread<'_>, slot: Option<NodeRef>) {
        self.cpp_flags().set(CPP_NODE_HAS_ASSIGNED_SLOT, slot.is_some());
        let slot = slot.map(NodeRef::pointer);
        match self.element_core() {
            Some(core) => core.set_assigned_slot(slot),
            None => ensure_text_extras(main_thread, self).core.set_assigned_slot(slot),
        }
    }

    /// The maximum length of the text of the form control whose value this node holds, if it is a Text node and has one.
    #[inline(always)]
    pub(crate) fn text_max_length(self) -> Option<u32> {
        text_extras(self)?.core.max_length()
    }

    /// Marks this node, a Text node, as one that holds the value of a password input, or not.
    pub(crate) fn set_is_password_input_text(self, value: bool) {
        self.core().set_is_password_input_text(value);
    }

    /// Sets the maximum length of the text of the form control whose value this node, a Text node, holds.
    pub(crate) fn set_text_max_length(self, main_thread: &mut MainThread<'_>, max_length: Option<u32>) {
        debug_assert!(matches!(
            self.node_type(),
            NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
        ));
        // NB: A Text node without extras has no maximum length.
        if max_length.is_none() && text_extras(self).is_none() {
            return;
        }
        ensure_text_extras(main_thread, self).core.set_max_length(max_length);
    }

    /// The node after this one in tree order that is a descendant of `root`, an inclusive ancestor of it, or none.
    #[inline(always)]
    pub(crate) fn next_in_subtree(self, root: NodeRef) -> Option<NodeRef> {
        if let Some(first_child) = self.first_child() {
            return Some(first_child);
        }
        let mut current = self;
        while current != root {
            if let Some(next_sibling) = current.next_sibling() {
                return Some(next_sibling);
            }
            current = current.parent()?;
        }
        None
    }

    /// The payload of an element of a class whose payload Rust defines, read for as long as the reference is borrowed,
    /// see element_objects.rs.
    ///
    /// # Safety
    ///
    /// The node must be an element of a class whose payload is `P`.
    #[inline(always)]
    pub(crate) unsafe fn payload<P: RustPayload>(&self) -> &P {
        // SAFETY: Guaranteed by the caller.
        unsafe { HTMLElementObjectWithPayload::<P>::payload_at(self.pinned_cell().cast()) }
    }

    /// The prefix of an HTML element, read for as long as the reference is borrowed, or none for a node that is no HTML
    /// element.
    #[inline(always)]
    pub(crate) fn html_element_prefix(&self) -> Option<&HTMLElementPrefix> {
        if !self.class_id().is_a(NodeClassId::HTMLElement) {
            return None;
        }
        // SAFETY: Every HTML element starts with an HTMLElementPrefix, see HTMLElementObject.
        Some(unsafe { prefix_of::<HTMLElementPrefix, _>(self.pinned_cell()) })
    }

    /// The state of an SVG element, read for as long as the reference is borrowed, or none for a node that is no SVG
    /// element.
    #[inline(always)]
    pub(crate) fn svg_element_state(&self) -> Option<&SvgElementState> {
        if !self.class_id().is_a(NodeClassId::SVGElement) {
            return None;
        }
        // SAFETY: The node is an SVG element.
        Some(unsafe { SVGElementObject::state_at(self.pinned_cell().cast()) })
    }

    /// The core of a slot, read for as long as the reference is borrowed, during which nothing may call into C++, or
    /// none for a node that is no slot.
    #[inline(always)]
    pub(super) fn slot_core(&self) -> Option<&SlotCore> {
        if !is_slot(*self) {
            return None;
        }
        // SAFETY: The payload of a slot is a SlotCore.
        Some(unsafe { self.payload::<SlotCore>() })
    }

    /// The prefix of an element, read for as long as the reference is borrowed, during which nothing may call into C++,
    /// or none for a node that is no element.
    #[inline(always)]
    pub(super) fn element_prefix(&self) -> Option<&ElementPrefix> {
        if !self.is_element() {
            return None;
        }
        // SAFETY: Every element starts with an ElementPrefix, which Element.cpp asserts.
        Some(unsafe { prefix_of::<ElementPrefix, _>(self.pinned_cell()) })
    }

    /// The core of a DocumentFragment node, read for as long as the reference is borrowed, during which nothing may call
    /// into C++, or none for any other node.
    #[inline(always)]
    pub(crate) fn document_fragment_core(&self) -> Option<&DocumentFragmentCore> {
        if self.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE {
            return None;
        }
        // SAFETY: Every DocumentFragment starts with a DocumentFragmentPrefix.
        Some(&unsafe { prefix_of::<DocumentFragmentPrefix, _>(self.pinned_cell()) }.core)
    }

    /// The core of a shadow root, read for as long as the reference is borrowed, during which nothing may call into
    /// C++, or none for a node that is no shadow root.
    #[inline(always)]
    pub(crate) fn shadow_root_core(&self) -> Option<&ShadowRootCore> {
        if !self.is_shadow_root() {
            return None;
        }
        // SAFETY: Every shadow root starts with a ShadowRootPrefix.
        Some(&unsafe { prefix_of::<ShadowRootPrefix, _>(self.pinned_cell()) }.core)
    }

    /// Whether the node is a shadow root that is user-agent internal.
    #[inline(always)]
    pub(crate) fn is_user_agent_internal_shadow_root(&self) -> bool {
        self.shadow_root_core()
            .is_some_and(|core| core.flags() & SHADOW_ROOT_IS_USER_AGENT_INTERNAL != 0)
    }

    /// The CPP_NODE_* flags of the node.
    #[inline(always)]
    pub(crate) fn cpp_flags(&self) -> &CppNodeFlags {
        self.core().cpp_flags()
    }

    /// The node's identity in its document's style engine, where it took one.
    #[inline(always)]
    pub(crate) fn style_node_id(self) -> Option<StyleNodeID> {
        self.core().style_node_id()
    }

    pub(crate) fn set_style_node_id(self, style_node: Option<StyleNodeID>) {
        self.core().set_style_node_id(style_node);
    }

    pub(crate) fn is_password_input_text(self) -> bool {
        self.core().is_password_input_text()
    }

    /// Whether the element is in its document's set of elements with rendered text.
    /// https://w3c.github.io/paint-timing/#set-of-elements-with-rendered-text
    #[inline(always)]
    pub(crate) fn is_in_set_of_elements_with_rendered_text(self) -> bool {
        self.core().cpp_flags().is_in_set_of_elements_with_rendered_text()
    }

    #[inline(always)]
    pub(crate) fn append_to_set_of_elements_with_rendered_text(self) {
        self.core().cpp_flags().append_to_set_of_elements_with_rendered_text();
    }

    /// Whether the node is a Text node that holds spelling markers.
    #[inline(always)]
    pub(crate) fn has_spelling_markers(self) -> bool {
        self.core().has_spelling_markers()
    }

    /// Notes whether the node is a Text node that holds spelling markers.
    #[inline(always)]
    pub(crate) fn set_has_spelling_markers(self, value: bool) {
        self.core().set_has_spelling_markers(value);
    }

    /// The host of a DocumentFragment node, which DOM::DocumentFragment keeps in its core, or none for any other node.
    /// https://dom.spec.whatwg.org/#concept-documentfragment-host
    #[inline(always)]
    pub fn host(self) -> Option<NodeRef> {
        if self.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE {
            return None;
        }
        // SAFETY: Every DocumentFragment starts with a DocumentFragmentPrefix.
        Self::follow(
            unsafe { prefix_of::<DocumentFragmentPrefix, _>(self.pinned_cell()) }
                .core
                .host(),
        )
    }

    /// The parent of the node, or its host where it is a shadow root.
    #[inline(always)]
    pub fn parent_or_shadow_host(self) -> Option<NodeRef> {
        match self.is_shadow_root() {
            true => self.host(),
            false => self.parent(),
        }
    }
}

/// A node or null, as a function that crosses to C++ takes or returns it: C++ sees it as a raw pointer, which every ABI
/// passes and returns as C does, where a GC::Ptr is a class that MSVC returns through a hidden pointer.
pub type RawNullableNodeRef = NullableNodeRef;

/// A node or null, as C++ hands one over: laid out as a GC::Ptr<DOM::Node>, which is what C++ sees it as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(transparent)]
pub struct NullableNodeRef(Option<NodeRef>);

impl From<Option<NodeRef>> for NullableNodeRef {
    #[inline(always)]
    fn from(node: Option<NodeRef>) -> Self {
        Self(node)
    }
}

impl From<NullableNodeRef> for Option<NodeRef> {
    #[inline(always)]
    fn from(node: NullableNodeRef) -> Self {
        node.0
    }
}

impl core::fmt::Debug for NodeRef {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "NodeRef({:p})", self.cell)
    }
}

// NB: The reference is laid out as a GC::Ref<DOM::Node>, a pointer to the start of the node's cell.
const _: () = assert!(size_of::<NodeRef>() == size_of::<usize>() && align_of::<NodeRef>() == align_of::<usize>());
const _: () = assert!(size_of::<Option<NodeRef>>() == size_of::<usize>());

#[cfg(test)]
mod tests {
    use super::super::test_tree::append_child;
    use super::super::test_tree::node;
    use super::super::test_tree::shadow_root;
    use super::*;

    #[test]
    fn a_reference_reads_the_links_its_read_handle_reads() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let first = node(&main_thread, NodeType::TEXT_NODE);
        let second = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(parent, first);
        append_child(parent, second);

        let [parent_ref, first_ref, second_ref] = [parent, first, second].map(NodeRef::from);
        assert_eq!(parent_ref.first_child(), Some(first_ref));
        assert_eq!(parent_ref.last_child(), Some(second_ref));
        assert_eq!(first_ref.parent(), Some(parent_ref));
        assert_eq!(first_ref.next_sibling(), Some(second_ref));
        assert_eq!(second_ref.previous_sibling(), Some(first_ref));
        assert_eq!(first_ref.previous_sibling(), None);
        assert_eq!(second_ref.root(), parent_ref);
        assert_eq!(first_ref.node_type(), NodeType::TEXT_NODE);
        assert!(second_ref.is_element());
    }

    #[test]
    fn a_reference_reads_links_as_they_are_when_asked() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let child = node(&main_thread, NodeType::ELEMENT_NODE);
        let parent_ref = NodeRef::from(parent);
        assert_eq!(parent_ref.first_child(), None);
        append_child(parent, child);
        assert_eq!(parent_ref.first_child(), Some(NodeRef::from(child)));
    }

    #[test]
    fn a_reference_reaches_shadow_roots_and_hosts() {
        let main_thread = MainThread::for_test();
        let host = node(&main_thread, NodeType::ELEMENT_NODE);
        let shadow_root = shadow_root(&main_thread, host);
        let [host_ref, shadow_root_ref] = [host, shadow_root].map(NodeRef::from);
        assert_eq!(host_ref.shadow_root(), Some(shadow_root_ref));
        assert_eq!(shadow_root_ref.host(), Some(host_ref));
        assert!(shadow_root_ref.is_shadow_root());
        assert_eq!(shadow_root_ref.shadow_root(), None);
        assert_eq!(host_ref.host(), None);
    }
}
