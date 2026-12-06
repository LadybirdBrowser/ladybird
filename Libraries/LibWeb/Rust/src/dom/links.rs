/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The writes of the tree state of DOM nodes: a node's links to its parent, children and siblings, the root of its tree,
//! which every node of a subtree names, and the generation of a child list that the child indices of its elements are
//! counted in. Rust is their only writer. Each write also moves the versions of the node document's trees that the live
//! collections follow, and the state that follows the children of a node: the count of animations associated with the
//! elements of its shadow-including inclusive subtree, and an element's subtree name filter. The fragment parser's
//! appends to the trees it builds before it inserts them leave out what can do nothing for those, see
//! append_new_child_for_parser().
//! https://dom.spec.whatwg.org/#concept-tree

use super::attributes::add_to_subtree_name_filter;
use super::child_index;
use super::node::NodeCell;
use super::node_core::NodePointer;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::tree_version;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Inserts `node`, the root of a tree of its own, into `parent`'s children before `child`, or appends it if `child` is
/// null, and makes `parent`'s root the root of every node of `node`'s subtree. Begins a new generation of `parent`'s
/// child list where an element joins it before another child.
///
/// NB: The links are written in place and nothing is called that could run script or allocate, so the read handles the
///     main thread token lends cannot live across it, which the token's mutable borrow says.
#[inline(always)]
pub(crate) fn insert_child(main_thread: &mut MainThread<'_>, parent: NodeRef, node: NodeRef, child: Option<NodeRef>) {
    insert_child_with_subtree_roots(main_thread, parent, node, child, SubtreeRoots::All);
}

/// Inserts `node` into `parent`'s children before `child`, as insert_child() does, but makes `parent`'s root the root
/// of the nodes of `node`'s subtree that `roots` says.
#[inline(always)]
pub(crate) fn insert_child_with_subtree_roots(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    node: NodeRef,
    child: Option<NodeRef>,
    roots: SubtreeRoots,
) {
    link_child(parent, node, child, roots);
    tree_version::child_list_changed(main_thread, parent, node.is_element());
    account_for_linked_child(parent, node);
}

/// Removes `node` from `parent`'s children, and makes `node` the root of every node of its subtree. Begins a new
/// generation of `parent`'s child list where an element leaves it from before another child.
#[inline(always)]
pub(crate) fn remove_child(main_thread: &mut MainThread<'_>, parent: NodeRef, node: NodeRef) {
    remove_child_with_subtree_roots(main_thread, parent, node, SubtreeRoots::All);
}

/// Removes `node` from `parent`'s children, as remove_child() does, but makes `node` the root of the nodes of its
/// subtree that `roots` says.
#[inline(always)]
pub(crate) fn remove_child_with_subtree_roots(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    node: NodeRef,
    roots: SubtreeRoots,
) {
    let count = node.associated_animation_count_in_subtree().get();
    if count != 0 {
        change_associated_animation_count(parent, -(count as i32));
    }
    unlink_child(parent, node, roots);
    tree_version::child_list_changed(main_thread, parent, node.is_element());
}

/// Which nodes of a subtree that joins or leaves a parent's children take the root of the tree they are then in, as the
/// links are written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubtreeRoots {
    /// Every node of the subtree.
    All,
    /// The subtree's root alone. Every other node keeps the root it had, until the caller gives it its new one with
    /// settle_root(), which it must do before anything reads the root of any of them.
    RootOnly,
}

/// Gives `node`, a node of a subtree whose links were written with SubtreeRoots::RootOnly, `root`, the root of the tree
/// it is now in, where it still names `old_root`, the root it had before. A node of a shadow tree of the subtree names
/// its shadow root, which it keeps, as does a node that already names its new root.
#[inline(always)]
pub(crate) fn settle_root(node: NodeRef, old_root: NodePointer, root: NodePointer) {
    let node_core = node.core();
    if node_core.root() == old_root {
        node_core.set_root(root);
    }
}

/// Puts `node`, which has just joined `parent`'s children, in the state that follows the children of `parent`: adds the
/// animations associated with its subtree to the counts of `parent` and its shadow-including ancestors, and the subtree
/// name filter of an element to that of an element parent and its ancestors, as an element's filter holds those of its
/// children.
#[inline(always)]
fn account_for_linked_child(parent: NodeRef, node: NodeRef) {
    let count = node.associated_animation_count_in_subtree().get();
    if count != 0 {
        change_associated_animation_count(parent, count as i32);
    }
    if let Some(node_core) = node.element_core()
        && parent.is_element()
    {
        add_to_subtree_name_filter(parent, node_core.subtree_name_filter());
    }
}

/// Adds `delta` to the count of animations associated with the elements of the shadow-including inclusive subtree of
/// `node` and of each of its shadow-including ancestors, as an animation comes to be associated with an element of the
/// subtree, or stops being, or a subtree with some joins or leaves it. A shadow root's subtree counts toward its host.
pub(crate) fn change_associated_animation_count(node: NodeRef, delta: i32) {
    let mut current = Some(node);
    while let Some(node) = current {
        let count = node.associated_animation_count_in_subtree();
        count.set(count.get().wrapping_add_signed(delta));
        current = match node.is_shadow_root() {
            true => node.host(),
            false => node.parent(),
        };
    }
}

/// Writes the links of `node`, which has no parent, as the last child of `parent`, but for its parent link.
/// https://dom.spec.whatwg.org/#concept-node-append
#[inline(always)]
fn link_last_child(parent: NodeRef, node: NodeRef) {
    let last_child = parent.core().last_child();
    match parent.last_child() {
        Some(last_child) => last_child.core().set_next_sibling(Some(node.pointer())),
        None => parent.core().set_first_child(Some(node.pointer())),
    }
    node.core().set_previous_sibling(last_child);
    parent.core().set_last_child(Some(node.pointer()));
}

#[inline]
fn link_child(parent: NodeRef, node: NodeRef, child: Option<NodeRef>, roots: SubtreeRoots) {
    assert!(node.parent().is_none(), "an inserted node has no parent");
    let node_core = node.core();
    match child {
        None => link_last_child(parent, node),
        Some(child) => {
            assert!(
                child.parent() == Some(parent),
                "the child to insert before is a child of the parent"
            );
            let previous_sibling = child.core().previous_sibling();
            node_core.set_previous_sibling(previous_sibling);
            node_core.set_next_sibling(Some(child.pointer()));
            match child.previous_sibling() {
                Some(previous_sibling) => previous_sibling.core().set_next_sibling(Some(node.pointer())),
                None => parent.core().set_first_child(Some(node.pointer())),
            }
            child.core().set_previous_sibling(Some(node.pointer()));
        }
    }
    node_core.set_parent(Some(parent.pointer()));
    match roots {
        SubtreeRoots::All => set_root_for_subtree(node, parent.core().root()),
        SubtreeRoots::RootOnly => node_core.set_root(parent.core().root()),
    }
    child_index::child_linked(parent, node, child);
}

#[inline]
fn unlink_child(parent: NodeRef, node: NodeRef, roots: SubtreeRoots) {
    assert!(node.parent() == Some(parent), "a removed node is a child of the parent");
    child_index::child_about_to_unlink(parent, node);
    let node_core = node.core();
    let previous_sibling = node_core.previous_sibling();
    let next_sibling = node_core.next_sibling();
    match node.next_sibling() {
        Some(next_sibling) => next_sibling.core().set_previous_sibling(previous_sibling),
        None => parent.core().set_last_child(previous_sibling),
    }
    match node.previous_sibling() {
        Some(previous_sibling) => previous_sibling.core().set_next_sibling(next_sibling),
        None => parent.core().set_first_child(next_sibling),
    }
    node_core.set_next_sibling(None);
    node_core.set_previous_sibling(None);
    node_core.set_parent(None);
    match roots {
        SubtreeRoots::All => set_root_for_subtree(node, node.pointer()),
        SubtreeRoots::RootOnly => node_core.set_root(node.pointer()),
    }
}

/// Makes `root` the root of every node of `node`'s inclusive subtree, in tree order.
/// https://dom.spec.whatwg.org/#concept-tree-root
fn set_root_for_subtree(node: NodeRef, root: NodePointer) {
    let mut current = node;
    loop {
        current.core().set_root(root);
        if let Some(first_child) = current.first_child() {
            current = first_child;
            continue;
        }
        loop {
            if current == node {
                return;
            }
            if let Some(next_sibling) = current.next_sibling() {
                current = next_sibling;
                break;
            }
            current = current.parent().expect("a node below the subtree's root has a parent");
        }
    }
}

/// Makes the root of `node`, which has just joined a parent's children, the root of every node of its subtree, for the
/// C++ steps of inserting it that read the root of a node below it before the walk that would give it its root, see
/// SubtreeRoots::RootOnly. Where the nodes have their root already, they keep it.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_settle_subtree_roots(node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    set_root_for_subtree(node, node.core().root());
}

/// Appends `node`, a node that the fragment parser just made, which has no parent and no children, to the children of
/// `parent`, an element that the parser made and has not inserted yet.
///
/// NB: The parser builds the tree below each node it inserts before it inserts it, and nothing can reach the nodes of
///     that tree meanwhile: no script runs, and no collection, observer, range or cache has seen them. So this writes
///     the links and the root of `node`, and adds the subtree name filter of an element to those of `parent` and its
///     ancestors, but leaves out the rest of insert_child(), which can do nothing for them:
///     - Moving the node tree version and the element tree version of the node document, which the live collections
///       follow. No collection can hold a node of the new tree, and the versions move as the parser inserts it.
///     - Beginning a new generation of `parent`'s child list, which only an element that joins before another child
///       does.
///     - Adding the animations associated with the subtree of `node` to the counts of `parent` and its ancestors, as a
///       new node without children has none.
#[inline(always)]
fn append_new_child_for_parser(parent: NodeRef, node: NodeRef) {
    debug_assert!(parent.is_element() && !parent.is_connected());
    debug_assert!(node.parent().is_none() && node.first_child().is_none());
    debug_assert!(node.associated_animation_count_in_subtree().get() == 0);
    link_last_child(parent, node);
    let node_core = node.core();
    node_core.set_parent(Some(parent.pointer()));
    node_core.set_root(parent.core().root());
    if let Some(element_core) = node.element_core() {
        add_to_subtree_name_filter(parent, element_core.subtree_name_filter());
    }
}

/// Appends `node` to the children of `parent`, for the fragment parser, see append_new_child_for_parser().
///
/// # Safety
///
/// The nodes must be live, `parent` an element that the fragment parser made and has not inserted yet, `node` a node
/// that it made, without a parent, children or associated animations, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_append_new_child_for_parser(parent: &NodeCell, node: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (parent, node) = unsafe {
        (
            NodeRef::from_cell(parent, &main_thread),
            NodeRef::from_cell(node, &main_thread),
        )
    };
    append_new_child_for_parser(parent, node);
}

/// Makes a Text node whose data is `data`, with the node document of `parent`, and appends it to the children of
/// `parent`, for the fragment parser, see append_new_child_for_parser().
///
/// # Safety
///
/// `parent` must be a live element that the fragment parser made and has not inserted yet, which the caller keeps alive
/// for the call, `data` the raw word of an AK::Utf16String whose reference the caller hands over, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_append_new_text_for_parser(parent: &NodeCell, data: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let (parent, data) = unsafe {
        (
            NodeRef::from_cell(parent, &main_thread),
            ak::Utf16String::from_raw_owned(data),
        )
    };
    let text = create_text(&mut main_thread, parent.document(), data);
    append_new_child_for_parser(parent, text);
}

/// Adds `delta` to the count of animations associated with the shadow-including inclusive subtree of `node` and of each
/// of its shadow-including ancestors, for the animations of an element and for a shadow root that is attached.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_change_associated_animation_count(node: &NodeCell, delta: i32) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(node, &main_thread) };
    change_associated_animation_count(node, delta);
}

/// Appends `node`, the root of a tree of its own, to `parent`'s children, for a test tree, whose read handles stay
/// across the write.
#[cfg(test)]
pub(crate) fn append_child_for_test(parent: NodeRef, node: NodeRef) {
    link_child(parent, node, None, SubtreeRoots::All);
}

#[cfg(test)]
mod tests {
    use super::super::node_core::NodeType;
    use super::super::test_tree::node;
    use super::*;

    fn nodes<const N: usize>(node_type: NodeType) -> [NodeRef; N] {
        let main_thread = MainThread::for_test();
        core::array::from_fn(|_| NodeRef::from(node(&main_thread, node_type)))
    }

    fn children(parent: NodeRef) -> Vec<NodeRef> {
        core::iter::successors(parent.first_child(), |child| child.next_sibling()).collect()
    }

    fn children_backwards(parent: NodeRef) -> Vec<NodeRef> {
        let mut children: Vec<NodeRef> =
            core::iter::successors(parent.last_child(), |child| child.previous_sibling()).collect();
        children.reverse();
        children
    }

    #[test]
    fn insertion_links_a_node_among_its_siblings() {
        let mut main_thread = MainThread::for_test();
        let [parent, a, b, c, d] = nodes(NodeType::ELEMENT_NODE);
        insert_child(&mut main_thread, parent, b, None);
        insert_child(&mut main_thread, parent, a, Some(b));
        insert_child(&mut main_thread, parent, d, None);
        insert_child(&mut main_thread, parent, c, Some(d));
        assert_eq!(children(parent), [a, b, c, d]);
        assert_eq!(children_backwards(parent), [a, b, c, d]);
        for child in [a, b, c, d] {
            assert_eq!(child.parent(), Some(parent));
            assert_eq!(child.root(), parent);
        }
    }

    #[test]
    fn removal_unlinks_a_node_from_its_siblings() {
        let mut main_thread = MainThread::for_test();
        let [parent, a, b, c] = nodes(NodeType::ELEMENT_NODE);
        for child in [a, b, c] {
            insert_child(&mut main_thread, parent, child, None);
        }
        remove_child(&mut main_thread, parent, b);
        assert_eq!(children(parent), [a, c]);
        assert_eq!(children_backwards(parent), [a, c]);
        assert_eq!((b.parent(), b.previous_sibling(), b.next_sibling()), (None, None, None));
        assert_eq!(b.root(), b);

        remove_child(&mut main_thread, parent, a);
        remove_child(&mut main_thread, parent, c);
        assert_eq!(children(parent), []);
        assert_eq!((parent.first_child(), parent.last_child()), (None, None));
    }

    #[test]
    fn a_subtree_takes_the_root_of_the_tree_it_joins_and_heads_its_own_when_it_leaves() {
        let mut main_thread = MainThread::for_test();
        let [root, outer, inner, deepest, sibling] = nodes(NodeType::ELEMENT_NODE);
        insert_child(&mut main_thread, inner, deepest, None);
        insert_child(&mut main_thread, outer, inner, None);
        insert_child(&mut main_thread, outer, sibling, None);
        assert_eq!(deepest.root(), outer);

        insert_child(&mut main_thread, root, outer, None);
        for node in [outer, inner, deepest, sibling] {
            assert_eq!(node.root(), root);
        }

        remove_child(&mut main_thread, outer, inner);
        assert_eq!([inner.root(), deepest.root()], [inner, inner]);
        assert_eq!([outer.root(), sibling.root()], [root, root]);
    }

    #[test]
    #[should_panic(expected = "an inserted node has no parent")]
    fn a_node_with_a_parent_cannot_be_inserted() {
        let mut main_thread = MainThread::for_test();
        let [first_parent, second_parent, child] = nodes(NodeType::ELEMENT_NODE);
        insert_child(&mut main_thread, first_parent, child, None);
        insert_child(&mut main_thread, second_parent, child, None);
    }
}
