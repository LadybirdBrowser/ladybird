/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The read-only algorithms of nodes, over the trees and the cores: tree order and its positions, inclusion, equality,
//! text content and namespace lookups.

use super::attr::attr_value;
use super::attr::same_namespace_and_local_name;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::qualified_name::XML_NAMESPACE;
use super::slots::is_slot;
use super::slots::slot_finds_slottables;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::units_equal;
use super::strings::units_equal_ascii;
use crate::stage::MainThread;
use ak::Utf16StringUnits;
use smallvec::SmallVec;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://dom.spec.whatwg.org/#dom-node-document_position_disconnected
pub const DOCUMENT_POSITION_DISCONNECTED: u16 = 0x01;
/// https://dom.spec.whatwg.org/#dom-node-document_position_preceding
pub const DOCUMENT_POSITION_PRECEDING: u16 = 0x02;
/// https://dom.spec.whatwg.org/#dom-node-document_position_following
pub const DOCUMENT_POSITION_FOLLOWING: u16 = 0x04;
/// https://dom.spec.whatwg.org/#dom-node-document_position_contains
pub const DOCUMENT_POSITION_CONTAINS: u16 = 0x08;
/// https://dom.spec.whatwg.org/#dom-node-document_position_contained_by
pub const DOCUMENT_POSITION_CONTAINED_BY: u16 = 0x10;
/// https://dom.spec.whatwg.org/#dom-node-document_position_implementation_specific
pub const DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: u16 = 0x20;

/// The number of ancestors of `node`, and its root.
#[inline(always)]
fn depth_and_root(node: NodeRef) -> (usize, NodeRef) {
    let mut depth = 0;
    let mut current = node;
    while let Some(parent) = current.parent() {
        depth += 1;
        current = parent;
    }
    (depth, current)
}

/// The ancestor of `node` that is `steps` steps up from it.
#[inline(always)]
fn ancestor_up(node: NodeRef, steps: usize) -> NodeRef {
    let mut current = node;
    for _ in 0..steps {
        current = current.parent().expect("the node is that deep");
    }
    current
}

/// Steps 6 to 10 of comparing the document positions of `node1` and `node2`, the nodes or the elements of the Attr
/// nodes of steps 2 to 5, where `attr1` and `attr2` say whether there were Attr nodes.
/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
fn compare_tree_positions(node1: NodeRef, node2: NodeRef, attr1: bool, attr2: bool) -> u16 {
    // 6. If node1 or node2 is null, or node1's root is not node2's root, then return the result of adding
    //    DOCUMENT_POSITION_DISCONNECTED, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC, and either
    //    DOCUMENT_POSITION_PRECEDING or DOCUMENT_POSITION_FOLLOWING, with the constraint that this is to be consistent,
    //    together.
    // NB: compare_document_position() answers where node1 or node2 is null.
    let (depth1, root1) = depth_and_root(node1);
    let (depth2, root2) = depth_and_root(node2);
    if root1 != root2 {
        // NB: Ordering by address is consistent for as long as the nodes live where they are, as C++ also orders them.
        let order = match node1.cell() as *const NodeCell > node2.cell() as *const NodeCell {
            true => DOCUMENT_POSITION_PRECEDING,
            false => DOCUMENT_POSITION_FOLLOWING,
        };
        return DOCUMENT_POSITION_DISCONNECTED | DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | order;
    }

    if node1 == node2 {
        // 7. If node1 is an ancestor of node2 and attr1 is null, or node1 is node2 and attr2 is non-null, then return
        //    the result of adding DOCUMENT_POSITION_CONTAINS to DOCUMENT_POSITION_PRECEDING.
        if attr2 {
            return DOCUMENT_POSITION_CONTAINS | DOCUMENT_POSITION_PRECEDING;
        }
        // 8. If node1 is a descendant of node2 and attr2 is null, or node1 is node2 and attr1 is non-null, then return
        //    the result of adding DOCUMENT_POSITION_CONTAINED_BY to DOCUMENT_POSITION_FOLLOWING.
        // NB: Step 1 answers where neither is an Attr node, and step 5 where both are, so attr1 is non-null here.
        return DOCUMENT_POSITION_CONTAINED_BY | DOCUMENT_POSITION_FOLLOWING;
    }

    let ancestor1 = ancestor_up(node1, depth1.saturating_sub(depth2));
    let ancestor2 = ancestor_up(node2, depth2.saturating_sub(depth1));

    if ancestor1 == ancestor2 {
        // 7. If node1 is an ancestor of node2 and attr1 is null, or node1 is node2 and attr2 is non-null, then return
        //    the result of adding DOCUMENT_POSITION_CONTAINS to DOCUMENT_POSITION_PRECEDING.
        if depth1 < depth2 && !attr1 {
            return DOCUMENT_POSITION_CONTAINS | DOCUMENT_POSITION_PRECEDING;
        }
        // 8. If node1 is a descendant of node2 and attr2 is null, or node1 is node2 and attr1 is non-null, then return
        //    the result of adding DOCUMENT_POSITION_CONTAINED_BY to DOCUMENT_POSITION_FOLLOWING.
        if depth1 > depth2 && !attr2 {
            return DOCUMENT_POSITION_CONTAINED_BY | DOCUMENT_POSITION_FOLLOWING;
        }
        // 9. If node1 is preceding node2, then return DOCUMENT_POSITION_PRECEDING.
        // NB: An ancestor precedes its descendants.
        if depth1 < depth2 {
            return DOCUMENT_POSITION_PRECEDING;
        }
        // 10. Return DOCUMENT_POSITION_FOLLOWING.
        return DOCUMENT_POSITION_FOLLOWING;
    }

    // NB: Below the deepest common ancestor, the order of its children that hold node1 and node2 decides.
    let (mut child1, mut child2) = (ancestor1, ancestor2);
    while child1.parent() != child2.parent() {
        child1 = child1.parent().expect("the nodes share a root");
        child2 = child2.parent().expect("the nodes share a root");
    }
    let mut sibling = child1.next_sibling();
    while let Some(node) = sibling {
        // 9. If node1 is preceding node2, then return DOCUMENT_POSITION_PRECEDING.
        if node == child2 {
            return DOCUMENT_POSITION_PRECEDING;
        }
        sibling = node.next_sibling();
    }
    // 10. Return DOCUMENT_POSITION_FOLLOWING.
    DOCUMENT_POSITION_FOLLOWING
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
pub(super) fn compare_document_position(this: NodeRef, other: NodeRef) -> u16 {
    // The compareDocumentPosition(other) method steps are:

    // 1. If this is other, then return zero.
    if this == other {
        return 0;
    }

    // 2. Let node1 be other and node2 be this.
    // 3. Let attr1 and attr2 be null.
    let (mut node1, mut node2) = (Some(other), Some(this));
    let (mut attr1, mut attr2) = (None, None);

    // 4. If node1 is an attribute, then set attr1 to node1 and node1 to attr1’s element.
    if let Some(core) = other.attr_core() {
        attr1 = Some(core);
        node1 = core.owner_element();
    }

    // 5. If node2 is an attribute, then:
    if let Some(core) = this.attr_core() {
        // 1. Set attr2 to node2 and node2 to attr2’s element.
        attr2 = Some(core);
        node2 = core.owner_element();

        // 2. If attr1 and node1 are non-null, and node2 is node1, then:
        if let (Some(attr1), Some(element)) = (attr1, node1)
            && node2 == node1
        {
            // 1. For each attr of node2’s attribute list:
            // NB: An Attr node with an element is the attribute of that element that has its namespace and local name.
            let attr1_name = attr1.qualified_name().parts();
            let attr2_name = core.qualified_name().parts();
            for attr in element
                .element_core()
                .expect("an Attr node's element is an element")
                .attributes()
            {
                // 1. If attr equals attr1, then return the result of adding DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC
                //    and DOCUMENT_POSITION_PRECEDING.
                if same_namespace_and_local_name(attr.name().parts(), attr1_name) {
                    return DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | DOCUMENT_POSITION_PRECEDING;
                }

                // 2. If attr equals attr2, then return the result of adding DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC
                //    and DOCUMENT_POSITION_FOLLOWING.
                if same_namespace_and_local_name(attr.name().parts(), attr2_name) {
                    return DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | DOCUMENT_POSITION_FOLLOWING;
                }
            }
        }
    }

    // 6. If node1 or node2 is null, or node1’s root is not node2’s root, then return the result of adding
    //    DOCUMENT_POSITION_DISCONNECTED, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC, and either
    //    DOCUMENT_POSITION_PRECEDING or DOCUMENT_POSITION_FOLLOWING, with the constraint that this is to be consistent,
    //    together.
    let (Some(node1), Some(node2)) = (node1, node2) else {
        // NB: An Attr node that has no element is ordered against the other node by address, as below.
        let address = |node: Option<NodeRef>, attr: NodeRef| match node {
            Some(node) => node.cell() as *const NodeCell,
            None => attr.cell() as *const NodeCell,
        };
        let order = match address(node1, other) > address(node2, this) {
            true => DOCUMENT_POSITION_PRECEDING,
            false => DOCUMENT_POSITION_FOLLOWING,
        };
        return DOCUMENT_POSITION_DISCONNECTED | DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC | order;
    };
    compare_tree_positions(node1, node2, attr1.is_some(), attr2.is_some())
}

/// The result of compareDocumentPosition(other) on `this`.
/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_compare_document_position(this: &NodeCell, other: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let [this, other] = [this, other].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    compare_document_position(this, other)
}

/// https://dom.spec.whatwg.org/#concept-shadow-including-root
pub(super) fn shadow_including_root(node: NodeRef) -> NodeRef {
    // The shadow-including root of an object is its root's host's shadow-including root, if the object's root is a
    // shadow root; otherwise its root.
    let mut root = node.root();
    while root.is_shadow_root() {
        let Some(host) = root.host() else {
            break;
        };
        root = host.root();
    }
    root
}

/// The shadow-including root of the node.
/// https://dom.spec.whatwg.org/#concept-shadow-including-root
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_shadow_including_root(node: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // SAFETY: The root is live as long as the node is.
    unsafe { &*core::ptr::from_ref(shadow_including_root(node).cell()) }
}

/// The parent of `node` in the flat tree, as the flat tree is built from the steps below: the node that appends it to
/// the pending nodes, if any.
/// https://drafts.csswg.org/css-shadow-1/#flat-tree
pub(crate) fn flat_tree_parent(node: NodeRef) -> Option<NodeRef> {
    // AD-HOC: A shadow root is not part of the flat tree, but some walks start at one. Continue them at the host, as its
    //         shadow-including parent.
    if node.is_shadow_root() {
        return node.host();
    }

    // pending node is a slot
    //     Find slottables for pending node, and append them to pending nodes, with pending node as their associated
    //     parent.
    if let Some(slot) = node.assigned_slot() {
        return Some(slot);
    }

    //     If no slottables were found for pending node, instead append its children to pending nodes, with pending
    //     node as their associated parent.
    let parent = node.parent()?;
    if is_slot(parent) {
        return (!slot_finds_slottables(parent)).then_some(parent);
    }

    // pending node is a shadow host
    //     Append the child nodes of the shadow root of the shadow tree it hosts to pending nodes, with pending node as
    //     their associated parent.
    if parent.is_shadow_root() {
        return parent.host();
    }

    // NB: Only the first matching step applies, so a shadow host does not append its own children: a child of one that
    //     no slot found above is not part of the flat tree.
    if parent.shadow_root().is_some() {
        return None;
    }

    // Otherwise,
    //     Append the child nodes of pending node's light tree to pending nodes, with pending node as their associated
    //     parent.
    Some(parent)
}

/// The nearest ancestor of `node` in the flat tree that is an HTML element, if any.
pub(crate) fn flat_tree_ancestor_html_element(node: NodeRef) -> Option<NodeRef> {
    let mut ancestor = flat_tree_parent(node)?;
    while !ancestor.class_id().is_a(NodeClassId::HTMLElement) {
        ancestor = flat_tree_parent(ancestor)?;
    }
    Some(ancestor)
}

/// Whether `node` is a shadow-including inclusive descendant of `other`.
/// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-descendant
pub(crate) fn is_shadow_including_inclusive_descendant_of(node: NodeRef, other: NodeRef) -> bool {
    // A shadow-including inclusive descendant is an object or one of its shadow-including descendants.
    // https://dom.spec.whatwg.org/#concept-shadow-including-descendant
    // An object A is a shadow-including descendant of an object B, if A is a descendant of B, or A's root is a shadow
    // root and A's root's host is a shadow-including inclusive descendant of B.
    // NB: One walk up from each node reaches both its ancestors and its root.
    let mut current = node;
    loop {
        if current == other {
            return true;
        }
        if let Some(parent) = current.parent() {
            current = parent;
            continue;
        }
        if !current.is_shadow_root() {
            return false;
        }
        let Some(host) = current.host() else {
            return false;
        };
        current = host;
    }
}

/// Whether `node` is a shadow-including descendant of `other`, or an inclusive one where `inclusive` says so.
/// https://dom.spec.whatwg.org/#concept-shadow-including-descendant
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_shadow_including_descendant_of(
    node: &NodeCell,
    other: &NodeCell,
    inclusive: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let [node, other] = [node, other].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    if node == other {
        return inclusive;
    }
    is_shadow_including_inclusive_descendant_of(node, other)
}

/// https://dom.spec.whatwg.org/#concept-closed-shadow-hidden
pub(crate) fn is_closed_shadow_hidden_from(a: NodeRef, b: NodeRef) -> bool {
    // A node A is closed-shadow-hidden from a node B if all of the following conditions are true:
    let mut a = a;
    loop {
        let a_root = a.root();

        // - A’s root is a shadow root.
        if !a_root.is_shadow_root() {
            return false;
        }

        // - A’s root is not a shadow-including inclusive ancestor of B.
        if is_shadow_including_inclusive_descendant_of(b, a_root) {
            return false;
        }

        // - A’s root is a shadow root whose mode is "closed" or A’s root’s host is closed-shadow-hidden from B.
        if a_root.is_closed_shadow_root() {
            return true;
        }
        let Some(host) = a_root.host() else {
            return false;
        };
        a = host;
    }
}

/// Whether `a` is closed-shadow-hidden from `b`, for DOM::Node.
/// https://dom.spec.whatwg.org/#concept-closed-shadow-hidden
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_closed_shadow_hidden_from(a: &NodeCell, b: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let [a, b] = [a, b].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    is_closed_shadow_hidden_from(a, b)
}

/// The shadow root whose tree holds the node, where it is no shadow root, or the one whose tree holds the host of the
/// shadow root the node is, or none.
fn containing_shadow_root(node: NodeRef) -> Option<NodeRef> {
    let mut node = node;
    while node.is_shadow_root() {
        node = node.host()?;
    }
    Some(node.root()).filter(|root| root.is_shadow_root())
}

/// The shadow root that holds the node, see containing_shadow_root(), for DOM::Node.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_containing_shadow_root(node: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // SAFETY: The shadow root is live as long as the node is.
    containing_shadow_root(node).map(|root| unsafe { &*core::ptr::from_ref(root.cell()) })
}

/// A string built from appended code units, one byte per code unit until a code unit above U+00FF comes along.
pub(super) struct ConcatenatedUnits {
    latin1: Vec<u8>,
    is_ascii: bool,
    utf16: Option<Vec<u16>>,
}

impl ConcatenatedUnits {
    /// An empty string to append to.
    pub(super) fn new() -> Self {
        Self {
            latin1: Vec::new(),
            is_ascii: true,
            utf16: None,
        }
    }

    pub(super) fn append(&mut self, units: Utf16StringUnits<'_>) {
        if let Some(utf16) = &mut self.utf16 {
            match units {
                Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                    utf16.extend(units.iter().map(|&unit| u16::from(unit)));
                }
                Utf16StringUnits::Utf16(units) => utf16.extend_from_slice(units),
            }
            return;
        }
        match units {
            Utf16StringUnits::Ascii(units) => self.latin1.extend_from_slice(units),
            Utf16StringUnits::Latin1(units) => {
                self.latin1.extend_from_slice(units);
                // NB: The units are looked at rather than taken at their word: a part of a string that holds
                //     non-ASCII code units may hold none of them.
                self.is_ascii &= units.is_ascii();
            }
            Utf16StringUnits::Utf16(units) => {
                let mut utf16 = Vec::with_capacity(self.latin1.len() + units.len());
                utf16.extend(self.latin1.iter().map(|&unit| u16::from(unit)));
                utf16.extend_from_slice(units);
                self.utf16 = Some(utf16);
            }
        }
    }

    pub(super) fn into_string(self) -> ak::Utf16String {
        match self.utf16 {
            Some(utf16) => ak::Utf16String::from_utf16(&utf16),
            None => ak::Utf16String::from_latin1_concatenation(self.latin1.len(), self.is_ascii, [&self.latin1[..]]),
        }
    }
}

/// The concatenation of the data of the Text nodes `nodes` yields, in the order it yields them.
pub(super) fn concatenated_data(main_thread: &MainThread<'_>, nodes: impl Iterator<Item = NodeRef>) -> ak::Utf16String {
    let mut nodes = nodes.map(|node| node.read(main_thread).data());
    let Some(first) = nodes.next() else {
        return ak::Utf16String::from_ascii(b"");
    };
    let Some(second) = nodes.next() else {
        // OPTIMIZATION: The data of one node is that node's own string.
        return first.to_utf16_string();
    };
    // NB: The data is copied as the walk reaches it, as walking the nodes again would cost more than growing the
    //     buffer.
    let mut units = ConcatenatedUnits {
        latin1: Vec::with_capacity(256),
        is_ascii: true,
        utf16: None,
    };
    units.append(first.units());
    units.append(second.units());
    for data in nodes {
        units.append(data.units());
    }
    units.into_string()
}

/// Whether the node is a Text node, which a CDATASection node is too.
#[inline(always)]
pub(super) fn is_text(node: NodeRef) -> bool {
    matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE)
}

/// The Text node descendants of `node`, in tree order.
pub(super) fn text_descendants(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    let mut current = node.first_child();
    core::iter::from_fn(move || {
        loop {
            let candidate = current?;
            let candidate_is_text = is_text(candidate);
            // NB: The walk goes down first, then to the next sibling of the nearest inclusive ancestor that has one,
            //     and stops back at the node. A Text node has no children.
            let first_child = match candidate_is_text {
                true => None,
                false => candidate.first_child(),
            };
            current = first_child.or_else(|| {
                let mut up = candidate;
                loop {
                    if up == node {
                        return None;
                    }
                    if let Some(next) = up.next_sibling() {
                        return Some(next);
                    }
                    up = up.parent()?;
                    if up == node {
                        return None;
                    }
                }
            });
            if candidate_is_text {
                return Some(candidate);
            }
        }
    })
}

/// https://dom.spec.whatwg.org/#concept-descendant-text-content
pub(crate) fn descendant_text_content(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    // The descendant text content of a node node is the concatenation of the data of all the Text node descendants of
    // node, in tree order.
    concatenated_data(main_thread, text_descendants(node))
}

/// The raw word of a reference to the descendant text content of the node, which passes to the caller.
/// https://dom.spec.whatwg.org/#concept-descendant-text-content
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_descendant_text_content(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    descendant_text_content(&main_thread, node).into_raw()
}

/// The raw word of a reference to the child text content of the node, which passes to the caller.
/// https://dom.spec.whatwg.org/#concept-child-text-content
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_child_text_content(node: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    child_text_content(&main_thread, node).into_raw()
}

/// https://dom.spec.whatwg.org/#concept-child-text-content
pub(crate) fn child_text_content(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    // The child text content of a node node is the concatenation of the data of all the Text node children of node, in
    // tree order.
    let mut current = node.first_child();
    let children = core::iter::from_fn(move || {
        let child = current?;
        current = child.next_sibling();
        Some(child)
    });
    concatenated_data(main_thread, children.filter(|child| is_text(*child)))
}

/// What locating a namespace answers, as C++ reads it.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LocatedNamespaceKind {
    Null,
    /// https://infra.spec.whatwg.org/#xml-namespace
    Xml,
    /// https://infra.spec.whatwg.org/#xmlns-namespace
    Xmlns,
    /// The string whose raw word the result holds, which the node keeps.
    String,
}

/// What locating a namespace or a namespace prefix answers: a kind, and for LocatedNamespaceKind::String, the raw word
/// of a string the node keeps, which C++ takes a reference of its own to.
#[repr(C)]
pub struct LocatedNamespace {
    pub kind: LocatedNamespaceKind,
    pub string: usize,
}

impl LocatedNamespace {
    const NULL: Self = Self {
        kind: LocatedNamespaceKind::Null,
        string: 0,
    };

    fn string(raw: usize) -> Self {
        Self {
            kind: LocatedNamespaceKind::String,
            string: raw,
        }
    }
}

/// https://infra.spec.whatwg.org/#xmlns-namespace
pub(super) const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

/// The element whose namespaces a lookup on `node` looks at, as the algorithms switch on the interface `node`
/// implements: the element itself, a document's document element, an Attr node's element, none for a doctype or a
/// document fragment, and otherwise its parent element.
fn element_to_look_up_on(node: NodeRef) -> Option<NodeRef> {
    match node.node_type() {
        NodeType::ELEMENT_NODE => Some(node),
        // Attr: its element, if it is non-null; otherwise null.
        NodeType::ATTRIBUTE_NODE => node.attr_core().expect("an Attr node has an Attr core").owner_element(),
        NodeType::DOCUMENT_NODE => {
            let mut child = node.first_child();
            while let Some(candidate) = child {
                if candidate.is_element() {
                    return Some(candidate);
                }
                child = candidate.next_sibling();
            }
            None
        }
        NodeType::DOCUMENT_TYPE_NODE | NodeType::DOCUMENT_FRAGMENT_NODE => None,
        _ => node.parent().filter(|parent| parent.is_element()),
    }
}

/// https://dom.spec.whatwg.org/#locate-a-namespace
pub(super) fn locate_a_namespace(node: NodeRef, prefix: Option<BorrowedString>) -> LocatedNamespace {
    // To locate a namespace for a node using prefix, switch on the interface node implements:
    // NB: The interfaces but Element lead to an element, or to null, see element_to_look_up_on(). For an Attr node:
    //     1. If its element is null, then return null.
    //     2. Return the result of running locate a namespace on its element using prefix.
    let Some(mut element) = element_to_look_up_on(node) else {
        return LocatedNamespace::NULL;
    };
    // Element
    loop {
        // 1. If prefix is "xml", then return the XML namespace.
        // 2. If prefix is "xmlns", then return the XMLNS namespace.
        if let Some(prefix) = prefix {
            if units_equal_ascii(prefix.units(), "xml") {
                return LocatedNamespace {
                    kind: LocatedNamespaceKind::Xml,
                    string: 0,
                };
            }
            if units_equal_ascii(prefix.units(), "xmlns") {
                return LocatedNamespace {
                    kind: LocatedNamespaceKind::Xmlns,
                    string: 0,
                };
            }
        }
        let core = element.element_core().expect("the node is an element");
        let name = core.qualified_name().parts();
        let (namespace, element_prefix) = (name.namespace(), name.prefix());

        // 3. If its namespace is non-null and its namespace prefix is prefix, then return namespace.
        if let Some(namespace) = namespace {
            let prefix_matches = match (element_prefix, prefix) {
                (None, None) => true,
                (Some(element_prefix), Some(prefix)) => units_equal(element_prefix.units(), prefix.units()),
                _ => false,
            };
            if prefix_matches {
                return LocatedNamespace::string(namespace.raw_identity());
            }
        }

        // 4. If it has an attribute whose namespace is the XMLNS namespace, namespace prefix is "xmlns", and local name
        //    is prefix, or if prefix is null and it has an attribute whose namespace is the XMLNS namespace, namespace
        //    prefix is null, and local name is "xmlns", then return its value if it is not the empty string, and null
        //    otherwise.
        for attribute in core.attributes() {
            let name = attribute.name().parts();
            let Some(attribute_namespace) = name.namespace() else {
                continue;
            };
            if !units_equal_ascii(attribute_namespace.units(), XMLNS_NAMESPACE) {
                continue;
            }
            let matches = match (prefix, name.prefix()) {
                (Some(prefix), Some(attribute_prefix)) => {
                    units_equal_ascii(attribute_prefix.units(), "xmlns")
                        && units_equal(name.local_name().units(), prefix.units())
                }
                (None, None) => units_equal_ascii(name.local_name().units(), "xmlns"),
                _ => false,
            };
            if matches {
                let value = attribute.value();
                if value.is_empty() {
                    return LocatedNamespace::NULL;
                }
                return LocatedNamespace::string(value.raw());
            }
        }

        // 5. If its parent element is null, then return null.
        // 6. Return the result of running locate a namespace on its parent element using prefix.
        match element.parent().filter(|parent| parent.is_element()) {
            Some(parent) => element = parent,
            None => return LocatedNamespace::NULL,
        }
    }
}

/// https://dom.spec.whatwg.org/#locate-a-namespace-prefix
fn locate_a_namespace_prefix(mut element: NodeRef, namespace: BorrowedString) -> LocatedNamespace {
    loop {
        let core = element.element_core().expect("the node is an element");
        let name = core.qualified_name().parts();
        let (element_namespace, element_prefix) = (name.namespace(), name.prefix());

        // 1. If element's namespace is namespace and its namespace prefix is non-null, then return its namespace prefix.
        if let (Some(element_namespace), Some(element_prefix)) = (element_namespace, element_prefix)
            && units_equal(element_namespace.units(), namespace.units())
        {
            return LocatedNamespace::string(element_prefix.raw_identity());
        }

        // 2. If element has an attribute whose namespace prefix is "xmlns" and value is namespace, then return
        //    element's first such attribute's local name.
        for attribute in core.attributes() {
            let name = attribute.name().parts();
            if name
                .prefix()
                .is_some_and(|prefix| units_equal_ascii(prefix.units(), "xmlns"))
                && units_equal(attribute.value().units(), namespace.units())
            {
                return LocatedNamespace::string(name.local_name().raw_identity());
            }
        }

        // 3. If element's parent element is not null, then return the result of running locate a namespace prefix on
        //    that element using namespace.
        // 4. Return null.
        match element.parent().filter(|parent| parent.is_element()) {
            Some(parent) => element = parent,
            None => return LocatedNamespace::NULL,
        }
    }
}

/// A namespace prefix that is in scope for a node.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InScopePrefixKind {
    Xml,
    Xmlns,
    /// The empty string.
    Empty,
    /// The string whose raw word the prefix holds, which the node keeps.
    String,
}

/// A namespace prefix get_in_scope_prefixes() has seen, and whether it is in scope.
#[derive(Clone, Copy)]
struct SeenPrefix {
    kind: InScopePrefixKind,
    string: usize,
    in_scope: bool,
}

impl SeenPrefix {
    fn literal(&self) -> Option<&'static str> {
        match self.kind {
            InScopePrefixKind::Xml => Some("xml"),
            InScopePrefixKind::Xmlns => Some("xmlns"),
            InScopePrefixKind::Empty => Some(""),
            InScopePrefixKind::String => None,
        }
    }

    fn borrowed(&self) -> BorrowedString {
        // SAFETY: The prefix is the raw word of a string the node keeps, which lives for as long as the walk does.
        unsafe { BorrowedString::from_raw(self.string) }
    }

    fn equals(&self, other: &SeenPrefix) -> bool {
        match (self.literal(), other.literal()) {
            (Some(literal), Some(other_literal)) => literal == other_literal,
            (Some(literal), None) => units_equal_ascii(other.borrowed().units(), literal),
            (None, Some(other_literal)) => units_equal_ascii(self.borrowed().units(), other_literal),
            (None, None) => units_equal(self.borrowed().units(), other.borrowed().units()),
        }
    }
}

/// The namespace prefixes in scope for `node`, in the order they are first seen, walking up from the element a lookup
/// on it looks at.
/// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
fn get_in_scope_prefixes(node: NodeRef) -> SmallVec<[SeenPrefix; 8]> {
    // "A namespace prefix is in scope if the DOM lookupNamespaceURI() method on the element would return a non-null
    // value for that prefix."
    let mut seen_prefixes: SmallVec<[SeenPrefix; 8]> = SmallVec::new();
    let mut see_prefix = |kind: InScopePrefixKind, string: usize, in_scope: bool| {
        let prefix = SeenPrefix { kind, string, in_scope };
        if seen_prefixes.iter().any(|seen| seen.equals(&prefix)) {
            return;
        }
        if in_scope
            && kind == InScopePrefixKind::String
            && !matches!(
                prefix.borrowed().units(),
                Utf16StringUnits::Ascii([]) | Utf16StringUnits::Latin1([]) | Utf16StringUnits::Utf16([])
            )
        {
            assert!(
                locate_a_namespace(node, Some(prefix.borrowed())).kind != LocatedNamespaceKind::Null,
                "a prefix in scope has a namespace"
            );
        }
        seen_prefixes.push(prefix);
    };

    see_prefix(InScopePrefixKind::Xml, 0, true);
    see_prefix(InScopePrefixKind::Xmlns, 0, true);

    let mut current = element_to_look_up_on(node);
    while let Some(element) = current {
        let core = element.element_core().expect("the node is an element");
        let name = core.qualified_name().parts();
        if name.namespace().is_some() {
            match name.prefix() {
                Some(prefix) => see_prefix(InScopePrefixKind::String, prefix.raw_identity(), true),
                None => see_prefix(InScopePrefixKind::Empty, 0, true),
            }
        }

        for attribute in core.attributes() {
            let name = attribute.name().parts();
            if !name
                .namespace()
                .is_some_and(|namespace| units_equal_ascii(namespace.units(), XMLNS_NAMESPACE))
            {
                continue;
            }

            let (kind, string) = match name.prefix() {
                None if units_equal_ascii(name.local_name().units(), "xmlns") => (InScopePrefixKind::Empty, 0),
                Some(prefix) if units_equal_ascii(prefix.units(), "xmlns") => {
                    (InScopePrefixKind::String, name.local_name().raw_identity())
                }
                _ => continue,
            };

            // NB: A declaration whose value is empty is seen, which keeps the prefix out of scope further up.
            see_prefix(kind, string, !attribute.value().is_empty());
        }

        current = element.parent().filter(|parent| parent.is_element());
    }

    seen_prefixes
}

/// Hands `declare` the namespace prefix and the namespace of each namespace prefix in scope for `element` but the empty
/// prefix and "xmlns", then none and the default namespace in scope for it, if it is not the empty string, as the XML
/// fragment parsing algorithm declares them in the start tag of its context element.
/// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
pub(crate) fn for_each_namespace_declaration_in_scope(
    element: NodeRef,
    mut declare: impl FnMut(Option<Utf16StringUnits<'_>>, Utf16StringUnits<'_>),
) {
    // declaring all the namespace prefixes that are in scope on that element in the DOM,
    for prefix in get_in_scope_prefixes(element) {
        // NB: Skipping the empty prefix because it is handled specially and the "xmlns" prefix because it is illegal to
        //     declare.
        match prefix.kind {
            _ if !prefix.in_scope => {}
            InScopePrefixKind::Xml => declare(
                Some(Utf16StringUnits::Ascii(b"xml")),
                Utf16StringUnits::Ascii(XML_NAMESPACE.as_bytes()),
            ),
            InScopePrefixKind::Xmlns | InScopePrefixKind::Empty => {}
            InScopePrefixKind::String if prefix.borrowed().units().is_empty() => {}
            InScopePrefixKind::String => {
                let namespace = locate_a_namespace(element, Some(prefix.borrowed()));
                assert!(
                    namespace.kind == LocatedNamespaceKind::String,
                    "a prefix in scope has a namespace"
                );
                // SAFETY: The node keeps the namespace.
                let namespace = unsafe { BorrowedString::from_raw(namespace.string) };
                declare(Some(prefix.borrowed().units()), namespace.units());
            }
        }
    }
    // as well as declaring the default namespace (if any) that is in scope on that element in the DOM.
    let default_namespace = locate_a_namespace(element, None);
    if default_namespace.kind == LocatedNamespaceKind::String {
        // SAFETY: The node keeps the namespace.
        let namespace = unsafe { BorrowedString::from_raw(default_namespace.string) };
        if !namespace.units().is_empty() {
            declare(None, namespace.units());
        }
    }
}

/// Locates a namespace for the node using the prefix `prefix`, which is null where `prefix_is_null` says so.
/// https://dom.spec.whatwg.org/#locate-a-namespace
///
/// # Safety
///
/// The node must be live, `prefix` the raw word of a live string unless `prefix_is_null`, and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_locate_a_namespace(
    node: &NodeCell,
    prefix: usize,
    prefix_is_null: bool,
) -> LocatedNamespace {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    // SAFETY: The prefix is live for the call.
    let prefix = (!prefix_is_null).then(|| unsafe { BorrowedString::from_raw(prefix) });
    locate_a_namespace(node, prefix)
}

/// The result of lookupPrefix(namespace) on the node, for a namespace that is neither null nor the empty string.
/// https://dom.spec.whatwg.org/#dom-node-lookupprefix
pub(super) fn lookup_prefix(node: NodeRef, namespace: BorrowedString) -> LocatedNamespace {
    // 2. Switch on the interface this implements:
    // NB: Each interface locates a namespace prefix for an element, or answers null, see element_to_look_up_on(). For
    //     an Attr node: Return the result of locating a namespace prefix for its element, if its element is non-null;
    //     otherwise null.
    match element_to_look_up_on(node) {
        Some(element) => locate_a_namespace_prefix(element, namespace),
        None => LocatedNamespace::NULL,
    }
}

/// Whether `a` equals `b`.
/// https://dom.spec.whatwg.org/#concept-node-equals
pub(super) fn equals(main_thread: &mut MainThread<'_>, a: NodeRef, b: NodeRef) -> bool {
    if a == b {
        return true;
    }
    // A node A equals a node B if all of the following conditions are true:
    // - A and B implement the same interfaces.
    // NB: The node type tells the interfaces apart, but for Text and CDATASection, which have their own types.
    let node_type = a.node_type();
    if node_type != b.node_type() {
        return false;
    }
    // - The following are equal, switching on the interface A implements:
    match node_type {
        // Element: Its namespace, namespace prefix, local name, and its attribute list's size.
        NodeType::ELEMENT_NODE => {
            let a_core = a.element_core().expect("the node is an element");
            let b_core = b.element_core().expect("the node is an element");
            // NB: Qualified names equal in every part share their parts.
            if a_core.qualified_name().identity() != b_core.qualified_name().identity() {
                return false;
            }
            let same_identity = |x: Option<&FlyStringField>, y: Option<&FlyStringField>| {
                x.map(FlyStringField::raw_identity) == y.map(FlyStringField::raw_identity)
            };
            let (a_attributes, b_attributes) = (a_core.attributes(), b_core.attributes());
            if a_attributes.len() != b_attributes.len() {
                return false;
            }
            // - If A is an element, each attribute in its attribute list has an attribute that equals an attribute in
            //   B's attribute list.
            // NB: Attributes equal when their namespaces, local names and values do.
            for a_attribute in a_attributes {
                let a_name = a_attribute.name();
                let equal = b_attributes.iter().any(|b_attribute| {
                    let b_name = b_attribute.name();
                    a_name.local_name().raw_identity() == b_name.local_name().raw_identity()
                        && same_identity(a_name.namespace(), b_name.namespace())
                        && units_equal(a_attribute.value().units(), b_attribute.value().units())
                });
                if !equal {
                    return false;
                }
            }
        }
        // Comment, Text: Its data.
        NodeType::COMMENT_NODE | NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
            if !units_equal(a.read(main_thread).data().units(), b.read(main_thread).data().units()) =>
        {
            return false;
        }
        // DocumentType: Its name, public ID, and system ID.
        NodeType::DOCUMENT_TYPE_NODE => {
            let a_core = a.document_type_core().expect("the node is a doctype");
            let b_core = b.document_type_core().expect("the node is a doctype");
            if a_core.name().raw_identity() != b_core.name().raw_identity()
                || !units_equal(a_core.public_id().units(), b_core.public_id().units())
                || !units_equal(a_core.system_id().units(), b_core.system_id().units())
            {
                return false;
            }
        }
        // ProcessingInstruction: Its target and data.
        NodeType::PROCESSING_INSTRUCTION_NODE => {
            let a_core = a
                .processing_instruction_core()
                .expect("the node is a processing instruction");
            let b_core = b
                .processing_instruction_core()
                .expect("the node is a processing instruction");
            if a_core.target().raw_identity() != b_core.target().raw_identity()
                || !units_equal(a.read(main_thread).data().units(), b.read(main_thread).data().units())
            {
                return false;
            }
        }
        // Attr: Its namespace, local name, and value.
        NodeType::ATTRIBUTE_NODE => {
            const ATTR: &str = "the node is an Attr node";
            if !same_namespace_and_local_name(
                a.attr_core().expect(ATTR).qualified_name().parts(),
                b.attr_core().expect(ATTR).qualified_name().parts(),
            ) {
                return false;
            }
            // NB: Reading the value of an Attr node can synchronize its element's style attribute, so each core is
            //     read again for its value.
            let a_value = attr_value(main_thread, a.attr_core().expect(ATTR));
            if a_value != attr_value(main_thread, b.attr_core().expect(ATTR)) {
                return false;
            }
        }
        _ => {}
    }

    // - A and B have the same number of children.
    // - Each child of A equals the child of B at the identical index.
    let (mut a_child, mut b_child) = (a.first_child(), b.first_child());
    loop {
        match (a_child, b_child) {
            (None, None) => return true,
            (Some(a_node), Some(b_node)) => {
                if !equals(main_thread, a_node, b_node) {
                    return false;
                }
                a_child = a_node.next_sibling();
                b_child = b_node.next_sibling();
            }
            _ => return false,
        }
    }
}

/// Whether the node is before `other` in tree order: in the same tree, and preceding it.
/// https://dom.spec.whatwg.org/#concept-tree-preceding
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_is_before(node: &NodeCell, other: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let [node, other] = [node, other].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    is_before(node, other)
}

/// Whether `node` is preceding `other`.
/// https://dom.spec.whatwg.org/#concept-tree-preceding
pub(crate) fn is_before(node: NodeRef, other: NodeRef) -> bool {
    // An object A is preceding an object B if A and B are in the same tree and A comes before B in tree order.
    node != other
        && compare_tree_positions(node, other, false, false)
            & (DOCUMENT_POSITION_DISCONNECTED | DOCUMENT_POSITION_PRECEDING)
            == DOCUMENT_POSITION_PRECEDING
}
