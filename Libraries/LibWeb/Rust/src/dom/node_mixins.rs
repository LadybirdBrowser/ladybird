/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The methods of the ParentNode and ChildNode mixins that insert nodes and strings, and insert adjacent, which
//! insertAdjacentElement() and insertAdjacentText() run.
//! https://dom.spec.whatwg.org/#interface-parentnode
//! https://dom.spec.whatwg.org/#interface-childnode

use hashbrown::HashSet;

use super::insert::push_children;
use super::insert::with_nodes_to_insert;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_objects::create_document_fragment;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::pre_insert::ChildrenToExclude;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::ensure_pre_insert_validity_of;
use super::pre_insert::pre_insert;
use super::replace::replace;
use super::replace::replace_all;
use super::replace::replace_all_collecting;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::strings::equals_ignoring_ascii_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// What an argument of the methods that take nodes and strings is.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeOrStringKind {
    /// The value is a pointer to a live node.
    Node,
    /// The value is the raw word of a live string.
    String,
}

/// An argument of the methods that take nodes and strings, `(Node or DOMString)...` in IDL.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NodeOrString {
    pub kind: NodeOrStringKind,
    pub value: usize,
}

impl NodeOrString {
    /// The node of the argument, if it is a node.
    fn node(self) -> Option<NodeRef> {
        match self.kind {
            // SAFETY: The value of a node argument points to a live node, which the caller roots.
            NodeOrStringKind::Node => Some(unsafe {
                NodeRef::from_cell_unchecked(core::ptr::NonNull::new(self.value as *mut NodeCell).expect("a node"))
            }),
            NodeOrStringKind::String => None,
        }
    }
}

/// The method of the ParentNode or ChildNode mixin that rust_dom_insert_nodes_or_strings() runs.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodesOrStringsMethod {
    Prepend,
    Append,
    ReplaceChildren,
    Before,
    After,
    ReplaceWith,
}

/// Pre-inserts `node` into `parent` before `child`, with the nodes of step 1 of inserting pushed to `list`, above the
/// nodes it holds as the call starts.
/// https://dom.spec.whatwg.org/#concept-node-pre-insert
pub(super) fn pre_insert_collecting(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    child: Option<NodeRef>,
    list: &mut RootedNodes<'_>,
) -> PreInsertValidity {
    with_nodes_to_insert(node, list, |nodes| pre_insert(main_thread, node, parent, child, nodes))
}

/// https://dom.spec.whatwg.org/#convert-nodes-into-a-node
///
/// `list` holds the nodes the strings are replaced with, and the nodes of inserting each node into the fragment. Answers
/// which DOMException to throw where appending a node to the fragment throws one.
fn convert_nodes_into_a_node(
    main_thread: &mut MainThread<'_>,
    nodes: &[NodeOrString],
    document: NodeRef,
    list: &mut RootedNodes<'_>,
) -> Result<NodeRef, PreInsertValidity> {
    // To convert nodes into a node, given nodes and document, run these steps:

    // 1. Replace each string of nodes with a new Text node whose data is the string and node document is document.
    let start = list.len();
    for argument in nodes {
        let node = match argument.node() {
            Some(node) => node,
            None => {
                // SAFETY: The value of a string argument is the raw word of a live string.
                let data = unsafe { BorrowedString::from_raw(argument.value) }.to_utf16_string();
                create_text(main_thread, document, data)
            }
        };
        list.push(node);
    }

    // 2. If nodes’s size is 1, then return nodes[0].
    if nodes.len() == 1 {
        return Ok(list.get(start));
    }

    // 3. Let fragment be a new DocumentFragment node whose node document is document.
    let fragment = create_document_fragment(main_thread, document);

    // 4. For each node of nodes: append node to fragment.
    for index in start..start + nodes.len() {
        let node = list.get(index);
        let validity = pre_insert_collecting(main_thread, node, fragment, None, list);
        if validity != PreInsertValidity::Valid {
            return Err(validity);
        }
    }

    // 5. Return fragment.
    Ok(fragment)
}

/// Whether `node` is one of the nodes of `nodes`.
fn nodes_contain(nodes: &[NodeOrString], node: NodeRef) -> bool {
    nodes.iter().any(|argument| argument.node() == Some(node))
}

/// Turns a result that holds no value into the validity it answers.
fn validity_of(result: Result<(), PreInsertValidity>) -> PreInsertValidity {
    result.err().unwrap_or(PreInsertValidity::Valid)
}

/// The validity as a result, an error where it says to throw.
fn check(validity: PreInsertValidity) -> Result<(), PreInsertValidity> {
    match validity {
        PreInsertValidity::Valid => Ok(()),
        _ => Err(validity),
    }
}

/// https://dom.spec.whatwg.org/#dom-parentnode-prepend
fn prepend(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    // 1. Let node be the result of converting nodes into a node given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 2. Pre-insert node into this before this’s first child.
    check(pre_insert_collecting(main_thread, node, this, this.first_child(), list))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-append
fn append(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    // 1. Let node be the result of converting nodes into a node given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 2. Append node to this.
    check(pre_insert_collecting(main_thread, node, this, None, list))
}

/// OPTIMIZATION: Replaces all of the children of `this` with `nodes`, as replaceChildren() does, without making the
///               DocumentFragment that converting the nodes into a node makes, which no one can observe, where there
///               are two nodes or more, none a DocumentFragment, each with the node document of `this`, no parent and no
///               second place in `nodes`, and `this` is no Document. Answers whether it did, or which DOMException to
///               throw where the pre-insert validity of a node into `this` says to throw one.
fn replace_children_without_fragment(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<bool, PreInsertValidity> {
    if nodes.len() < 2 || this.node_type() == NodeType::DOCUMENT_NODE {
        return Ok(false);
    }
    let start = list.len();
    let mut seen = HashSet::with_capacity(nodes.len());
    for argument in nodes {
        let can_take = argument.node().filter(|&node| {
            node.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE
                && node.parent().is_none()
                && node.document() == this.document()
                && seen.insert(core::ptr::from_ref(node.cell()))
        });
        let Some(node) = can_take else {
            list.truncate(start);
            return Ok(false);
        };
        let validity = ensure_pre_insert_validity_of(main_thread, node, this, None, ChildrenToExclude::ParentsChildren);
        if validity != PreInsertValidity::Valid {
            list.truncate(start);
            return Err(validity);
        }
        list.push(node);
    }
    let removed_start = list.len();
    push_children(this, list);
    let (added_nodes, removed_nodes) = list.as_slice()[start..].split_at(removed_start - start);
    replace_all(main_thread, None, this, added_nodes, removed_nodes);
    list.truncate(start);
    Ok(true)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-replacechildren
fn replace_children(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    if replace_children_without_fragment(main_thread, this, nodes, list)? {
        return Ok(());
    }

    // 1. Let node be the result of converting nodes into a node given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 2. Ensure pre-insert validity of node into this before null.
    check(ensure_pre_insert_validity_of(
        main_thread,
        node,
        this,
        None,
        ChildrenToExclude::ParentsChildren,
    ))?;

    // 3. Replace all with node within this.
    replace_all_collecting(main_thread, Some(node), this, list);
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-childnode-before
fn before(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    // 1. Let parent be this’s parent.
    // 2. If parent is null, then return.
    let Some(parent) = this.parent() else {
        return Ok(());
    };

    // 3. Let viablePreviousSibling be this’s first preceding sibling not in nodes; otherwise null.
    let mut viable_previous_sibling = this.previous_sibling();
    while let Some(sibling) = viable_previous_sibling
        && nodes_contain(nodes, sibling)
    {
        viable_previous_sibling = sibling.previous_sibling();
    }

    // 4. Let node be the result of converting nodes into a node, given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 5. If viablePreviousSibling is null, then set it to parent’s first child; otherwise to viablePreviousSibling’s next
    //    sibling.
    let viable_previous_sibling = match viable_previous_sibling {
        None => parent.first_child(),
        Some(sibling) => sibling.next_sibling(),
    };

    // 6. Pre-insert node into parent before viablePreviousSibling.
    check(pre_insert_collecting(
        main_thread,
        node,
        parent,
        viable_previous_sibling,
        list,
    ))
}

/// This’s first following sibling not in `nodes`, or none.
fn viable_next_sibling(this: NodeRef, nodes: &[NodeOrString]) -> Option<NodeRef> {
    let mut viable_next_sibling = this.next_sibling();
    while let Some(sibling) = viable_next_sibling
        && nodes_contain(nodes, sibling)
    {
        viable_next_sibling = sibling.next_sibling();
    }
    viable_next_sibling
}

/// https://dom.spec.whatwg.org/#dom-childnode-after
fn after(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    // 1. Let parent be this’s parent.
    // 2. If parent is null, then return.
    let Some(parent) = this.parent() else {
        return Ok(());
    };

    // 3. Let viableNextSibling be this’s first following sibling not in nodes; otherwise null.
    let viable_next_sibling = viable_next_sibling(this, nodes);

    // 4. Let node be the result of converting nodes into a node, given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 5. Pre-insert node into parent before viableNextSibling.
    check(pre_insert_collecting(
        main_thread,
        node,
        parent,
        viable_next_sibling,
        list,
    ))
}

/// https://dom.spec.whatwg.org/#dom-childnode-replacewith
fn replace_with(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    nodes: &[NodeOrString],
    list: &mut RootedNodes<'_>,
) -> Result<(), PreInsertValidity> {
    // 1. Let parent be this’s parent.
    // 2. If parent is null, then return.
    let Some(parent) = this.parent() else {
        return Ok(());
    };

    // 3. Let viableNextSibling be this’s first following sibling not in nodes; otherwise null.
    let viable_next_sibling = viable_next_sibling(this, nodes);

    // 4. Let node be the result of converting nodes into a node, given nodes and this’s node document.
    let node = convert_nodes_into_a_node(main_thread, nodes, this.document(), list)?;

    // 5. If this’s parent is parent, replace this with node within parent.
    //    NOTE: This could have been inserted into node.
    if this.parent() == Some(parent) {
        return check(with_nodes_to_insert(node, list, |nodes| {
            replace(main_thread, this, node, parent, nodes)
        }));
    }

    // 6. Otherwise, pre-insert node into parent before viableNextSibling.
    check(pre_insert_collecting(
        main_thread,
        node,
        parent,
        viable_next_sibling,
        list,
    ))
}

/// Runs `method` on `this` with the `count` arguments at `arguments`, for DOM::Node, and answers which DOMException to
/// throw if it throws one. `list` holds the nodes the method collects.
///
/// # Safety
///
/// The node must be live, `arguments` must point to `count` arguments whose nodes and strings are live and rooted for
/// the call, in memory nothing else writes for the call, `list` the core of an empty DOM::RootedNodeList that lives for
/// the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_insert_nodes_or_strings(
    this: &NodeCell,
    method: NodesOrStringsMethod,
    arguments: *const NodeOrString,
    count: usize,
    list: &RootedNodeListCore,
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let this = unsafe { NodeRef::from_cell(this, &main_thread) };
    // SAFETY: The arguments are live for the call, and nothing writes them.
    let nodes = unsafe { ak::slice_from_raw_parts(arguments, count) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    let steps = match method {
        NodesOrStringsMethod::Prepend => prepend,
        NodesOrStringsMethod::Append => append,
        NodesOrStringsMethod::ReplaceChildren => replace_children,
        NodesOrStringsMethod::Before => before,
        NodesOrStringsMethod::After => after,
        NodesOrStringsMethod::ReplaceWith => replace_with,
    };
    validity_of(steps(&mut main_thread, this, nodes, &mut list))
}

/// https://dom.spec.whatwg.org/#insert-adjacent
///
/// Answers the node it returns, or which DOMException to throw, PreInsertValidity::InvalidAdjacentPosition where `where`
/// matches no position.
fn insert_adjacent(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    where_: &BorrowedString,
    node: NodeRef,
    list: &mut RootedNodes<'_>,
) -> Result<Option<NodeRef>, PreInsertValidity> {
    // To insert adjacent, given an element element, string where, and a node node, run the steps associated with the
    // first ASCII case-insensitive match for where:
    let matches =
        |position: &str| equals_ignoring_ascii_case(where_.units(), ak::Utf16StringUnits::Ascii(position.as_bytes()));
    let (parent, child) = if matches("beforebegin") {
        // "beforebegin"
        //     If element’s parent is null, return null.
        //     Return the result of pre-inserting node into element’s parent before element.
        let Some(parent) = element.parent() else {
            return Ok(None);
        };
        (parent, Some(element))
    } else if matches("afterbegin") {
        // "afterbegin"
        //     Return the result of pre-inserting node into element before element’s first child.
        (element, element.first_child())
    } else if matches("beforeend") {
        // "beforeend"
        //     Return the result of pre-inserting node into element before null.
        (element, None)
    } else if matches("afterend") {
        // "afterend"
        //     If element’s parent is null, return null.
        //     Return the result of pre-inserting node into element’s parent before element’s next sibling.
        let Some(parent) = element.parent() else {
            return Ok(None);
        };
        (parent, element.next_sibling())
    } else {
        // Otherwise
        //     Throw a "SyntaxError" DOMException.
        return Err(PreInsertValidity::InvalidAdjacentPosition);
    };
    check(pre_insert_collecting(main_thread, node, parent, child, list))?;
    Ok(Some(node))
}

/// Runs insert adjacent given `element`, the string whose raw word is `where_`, and `node`, for DOM::Element, and
/// answers which DOMException to throw if it throws one. Sets `inserted` to whether it returns the node rather than
/// null. `list` holds the nodes of inserting.
/// https://dom.spec.whatwg.org/#insert-adjacent
///
/// # Safety
///
/// The nodes must be live and rooted for the call, `where_` the raw word of a live string, `list` the core of an empty
/// DOM::RootedNodeList that lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_insert_adjacent(
    element: &NodeCell,
    where_: usize,
    node: &NodeCell,
    list: &RootedNodeListCore,
    inserted: &mut bool,
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (element, node) = (reference(element), reference(node));
    // SAFETY: The string is live for the call.
    let where_ = unsafe { BorrowedString::from_raw(where_) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    let result = insert_adjacent(&mut main_thread, element, &where_, node, &mut list);
    *inserted = matches!(result, Ok(Some(_)));
    validity_of(result.map(|_| ()))
}

/// The insertAdjacentText(where, data) method steps on `element`, with the strings whose raw words are `where_` and
/// `data`, for DOM::Element, which answer which DOMException to throw if they throw one. `list` holds the nodes of
/// inserting.
/// https://dom.spec.whatwg.org/#dom-element-insertadjacenttext
///
/// # Safety
///
/// The node must be live, `where_` and `data` the raw words of live strings, `list` the core of an empty
/// DOM::RootedNodeList that lives for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_insert_adjacent_text(
    element: &NodeCell,
    where_: usize,
    data: usize,
    list: &RootedNodeListCore,
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The strings are live for the call.
    let (where_, data) = unsafe { (BorrowedString::from_raw(where_), BorrowedString::from_raw(data)) };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };

    // 1. Let text be a new Text node whose data is data and node document is this’s node document.
    let text = create_text(&mut main_thread, element.document(), data.to_utf16_string());

    // 2. Run insert adjacent, given this, where, and text.
    //    NOTE: This method returns nothing because it existed before we had a chance to design it.
    validity_of(insert_adjacent(&mut main_thread, element, &where_, text, &mut list).map(|_| ()))
}
