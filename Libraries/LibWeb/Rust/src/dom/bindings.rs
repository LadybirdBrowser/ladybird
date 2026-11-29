/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the WebIDL bindings of the DOM interfaces that libweb_bindings_rust implements in Rust, which
//! links this crate and calls them as Rust functions, without going through C++. Each mints the main thread token for
//! its call, so the bindings crate never holds one, and takes the nodes the bindings found behind their wrappers as the
//! starts of their cells.

use core::ffi::c_void;
use core::ptr::NonNull;

use super::attr::AttrCore;
use super::character_data::whole_text as text_whole_text;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeCore;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::prefix::AttrPrefix;
use super::prefix::NodePrefix;
use super::prefix::WrappablePrefix;
use super::prefix::prefix_of;
use super::queries::compare_document_position as node_compare_document_position;
use super::queries::equals;
use super::queries::shadow_including_root;

crate::stage::main_thread_ffi_entries!(without_host);

// The offsets that the engine follows from a node to the node a direct getter returns, and on to that node's wrapper
// in the main world, which it returns without calling the getter. See JS::DirectGetterConfiguration.

/// The offset of Bindings::Wrappable::m_main_world_wrapper, a GC::Weak, in a node.
pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
/// The offset of the GC::Member that names the parent of a node.
pub const NODE_PARENT_NODE_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::PARENT_OFFSET;
/// The offset of the GC::Member that names the first child of a node.
pub const NODE_FIRST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::FIRST_CHILD_OFFSET;
/// The offset of the GC::Member that names the last child of a node.
pub const NODE_LAST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::LAST_CHILD_OFFSET;
/// The offset of the GC::Member that names the previous sibling of a node.
pub const NODE_PREVIOUS_SIBLING_OFFSET: usize =
    core::mem::offset_of!(NodePrefix, core) + NodeCore::PREVIOUS_SIBLING_OFFSET;
/// The offset of the GC::Member that names the next sibling of a node.
pub const NODE_NEXT_SIBLING_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::NEXT_SIBLING_OFFSET;
/// The offset of the GC::Member that names the element of an Attr node.
pub const ATTR_OWNER_ELEMENT_OFFSET: usize = core::mem::offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET;

/// The class of the C++ object that a wrapper wraps, which is NodeClassId::NotANode for one that is no node.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn node_class_id_of_wrappable(wrappable: NonNull<c_void>) -> NodeClassId {
    // NB: Every GC::Cell keeps the class id in the embedder's bytes of its header, which are 0, NodeClassId::NotANode,
    //     for a cell that is no node. See Bindings::Wrappable::node_class_id().
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeClassId::of_cell(wrappable.as_ptr().cast_const()) }
}

/// The node's wrapper in the main world, which Bindings::Wrappable::m_main_world_wrapper holds, or none while it has
/// none.
///
/// # Safety
///
/// The node must be live.
#[inline(always)]
pub unsafe fn main_world_wrapper(node: &NodeCell) -> Option<NonNull<c_void>> {
    // SAFETY: Every node starts with a WrappablePrefix, which Node.h asserts, and it is live.
    unsafe { prefix_of::<WrappablePrefix, _>(node).main_world_wrapper() }
}

/// The node, as the steps of a member of an interface it implements hold it.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
unsafe fn node(node: &NodeCell) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    unsafe { NodeRef::from_cell(node, &main_thread) }
}

/// https://dom.spec.whatwg.org/#dom-node-nodetype
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_type(this: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The nodeType getter steps are to return the first matching statement, switching on the interface this
    // implements:
    // NB: The core keeps the node's type as the value these steps return.
    this.node_type().value()
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_connected(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The isConnected getter steps are to return true, if this is connected; otherwise false.
    this.is_connected()
}

/// The cell of a node that the DOM keeps alive for as long as it keeps `this` alive, which the caller holds.
#[inline(always)]
fn cell_of(_this: &NodeCell, node: NodeRef) -> &NodeCell {
    // SAFETY: The node lives as long as the node the caller holds, for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn owner_document(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The ownerDocument getter steps are to return null, if this is a document; otherwise this’s node document.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return None;
    }
    Some(cell_of(this, node.document()))
}

/// https://dom.spec.whatwg.org/#dom-node-getrootnode
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_root_node(this: &NodeCell, composed: bool) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The getRootNode(options) method steps are to return this’s shadow-including root if options["composed"] is
    // true; otherwise this’s root.
    let root = match composed {
        true => shadow_including_root(node),
        false => node.root(),
    };
    cell_of(this, root)
}

/// The behavior of the direct getter of a tree link of the node, which the engine calls only when it does not follow
/// the link itself, see NODE_PARENT_NODE_OFFSET and the others.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn tree_link(this: &NodeCell, link: TreeLink) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    let linked = match link {
        // https://dom.spec.whatwg.org/#dom-node-parentnode
        // The parentNode getter steps are to return this’s parent.
        TreeLink::Parent => node.parent(),
        // https://dom.spec.whatwg.org/#dom-node-firstchild
        // The firstChild getter steps are to return this’s first child.
        TreeLink::FirstChild => node.first_child(),
        // https://dom.spec.whatwg.org/#dom-node-lastchild
        // The lastChild getter steps are to return this’s last child.
        TreeLink::LastChild => node.last_child(),
        // https://dom.spec.whatwg.org/#dom-node-previoussibling
        // The previousSibling getter steps are to return this’s previous sibling.
        TreeLink::PreviousSibling => node.previous_sibling(),
        // https://dom.spec.whatwg.org/#dom-node-nextsibling
        // The nextSibling getter steps are to return this’s next sibling.
        TreeLink::NextSibling => node.next_sibling(),
    };
    linked.map(|linked| cell_of(this, linked))
}

/// A tree link of a node that an attribute of Node returns.
#[derive(Clone, Copy)]
pub enum TreeLink {
    Parent,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
}

/// https://dom.spec.whatwg.org/#dom-node-parentelement
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn parent_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The parentElement getter steps are to return this’s parent element.
    node.parent()
        .filter(|parent| parent.is_element())
        .map(|parent| cell_of(this, parent))
}

/// https://dom.spec.whatwg.org/#dom-node-haschildnodes
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_child_nodes(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The hasChildNodes() method steps are to return true if this has children; otherwise false.
    node.first_child().is_some()
}

/// https://dom.spec.whatwg.org/#dom-node-isequalnode
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_equal_node(this: &NodeCell, other_node: Option<&NodeCell>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // The isEqualNode(otherNode) method steps are to return true if otherNode is non-null and this equals otherNode;
    // otherwise false.
    let Some(other_node) = other_node else {
        return false;
    };
    // SAFETY: The nodes are live.
    let [this, other_node] = [this, other_node].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    equals(&mut main_thread, this, other_node)
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn compare_document_position(this: &NodeCell, other: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let [this, other] = [this, other].map(|cell| unsafe { node(cell) });
    node_compare_document_position(this, other)
}

/// https://dom.spec.whatwg.org/#dom-node-contains
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn contains(this: &NodeCell, other: Option<&NodeCell>) -> bool {
    // The contains(other) method steps are to return true if other is an inclusive descendant of this; otherwise false
    // (including when other is null).
    let Some(other) = other else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    let [this, other] = [this, other].map(|cell| unsafe { node(cell) });
    core::iter::successors(Some(other), |node| node.parent()).any(|ancestor| ancestor == this)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn first_element_child(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The firstElementChild getter steps are to return the first child that is an element; otherwise null.
    core::iter::successors(node.first_child(), |child| child.next_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn last_element_child(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The lastElementChild getter steps are to return the last child that is an element; otherwise null.
    core::iter::successors(node.last_child(), |child| child.previous_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-childelementcount
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn child_element_count(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The childElementCount getter steps are to return the number of children of this that are elements.
    let count = core::iter::successors(node.first_child(), |child| child.next_sibling())
        .filter(|child| child.is_element())
        .count();
    // NB: The bindings return the count as an unsigned long, as the C++ ones did.
    count as u32
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-previouselementsibling
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn previous_element_sibling(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The previousElementSibling getter steps are to return the first preceding sibling that is an element; otherwise
    // null.
    core::iter::successors(node.previous_sibling(), |sibling| sibling.previous_sibling())
        .find(|sibling| sibling.is_element())
        .map(|sibling| cell_of(this, sibling))
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-nextelementsibling
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn next_element_sibling(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The nextElementSibling getter steps are to return the first following sibling that is an element; otherwise
    // null.
    core::iter::successors(node.next_sibling(), |sibling| sibling.next_sibling())
        .find(|sibling| sibling.is_element())
        .map(|sibling| cell_of(this, sibling))
}

/// https://dom.spec.whatwg.org/#dom-characterdata-length
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn character_data_length(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The length getter steps are to return this’s length.
    // NB: The bindings return the length as an unsigned long, as the C++ ones did.
    node.read(&main_thread).length() as u32
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
///
/// # Safety
///
/// The node must be a live Text node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn whole_text(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    text_whole_text(&main_thread, node)
}

/// https://dom.spec.whatwg.org/#dom-processinginstruction-target
///
/// # Safety
///
/// The node must be a live processing instruction, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn processing_instruction_target(this: &NodeCell) -> ak::Utf16FlyString {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The target getter steps are to return this’s target.
    node.processing_instruction_core()
        .expect("the node is a processing instruction")
        .target()
        .to_fly_string()
}

/// A string of a doctype that an attribute of DocumentType returns.
#[derive(Clone, Copy)]
pub enum DocumentTypeString {
    Name,
    PublicId,
    SystemId,
}

/// https://dom.spec.whatwg.org/#dom-documenttype-name
///
/// # Safety
///
/// The node must be a live doctype, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_type_string(this: &NodeCell, string: DocumentTypeString) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    let core = node.document_type_core().expect("the node is a doctype");
    match string {
        // The name, publicId, and systemId getter steps are to return this’s name, public ID, and system ID,
        // respectively.
        DocumentTypeString::Name => core.name().to_fly_string().into(),
        DocumentTypeString::PublicId => core.public_id().to_utf16_string(),
        DocumentTypeString::SystemId => core.system_id().to_utf16_string(),
    }
}

/// A part of the name of an Attr node that an attribute of Attr returns.
#[derive(Clone, Copy)]
pub enum AttrNamePart {
    Namespace,
    Prefix,
    LocalName,
    QualifiedName,
}

/// https://dom.spec.whatwg.org/#dom-attr-namespaceuri
///
/// # Safety
///
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_name_part(this: &NodeCell, part: AttrNamePart) -> Option<ak::Utf16FlyString> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    let name = node
        .attr_core()
        .expect("the node is an Attr node")
        .qualified_name()
        .parts();
    match part {
        // The namespaceURI getter steps are to return this’s namespace.
        AttrNamePart::Namespace => name.namespace().map(|namespace| namespace.to_fly_string()),
        // The prefix getter steps are to return this’s namespace prefix.
        AttrNamePart::Prefix => name.prefix().map(|prefix| prefix.to_fly_string()),
        // The localName getter steps are to return this’s local name.
        AttrNamePart::LocalName => Some(name.local_name().to_fly_string()),
        // The name getter steps are to return this’s qualified name.
        AttrNamePart::QualifiedName => Some(name.as_string().to_fly_string()),
    }
}

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
///
/// # Safety
///
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_owner_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The ownerElement getter steps are to return this’s element.
    node.attr_core()
        .expect("the node is an Attr node")
        .owner_element()
        .map(|element| cell_of(this, element))
}
