/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The version counters of the trees of nodes, for caches that depend on a tree's structure or contents.
//!
//! The DOM tree version of a tree moves whenever a node is inserted into or removed from it, or an element attribute in
//! it changes; its character data version whenever CharacterData in it is modified. A connected node's tree is its
//! document; a disconnected node's is the tree under its root. Counting per tree keeps a document's churn from
//! invalidating caches keyed on disconnected trees, and vice versa. A document or a DocumentFragment that heads a tree
//! keeps its counters, see TreeVersions; a lone node that cannot have children heads a tree nothing can be cached on,
//! so it keeps none.
//!
//! Every move takes a stamp from one counter no tree has had before, so a version remembered from one tree is never
//! mistaken for the version of another.
//!
//! An element that heads a tree keeps no counters either, so that elements need not carry them, as only a disconnected
//! element heads a tree. The trees whose root is an element share one pair of counters in the DocumentCore of their
//! root's node document instead, so a cache keyed on such a tree finds it changed after a change to any of them. That
//! is coarser, but never stale, and leaves the document's own tree and the trees of other documents alone.
//!
//! A document also counts the changes to the children of the nodes whose node document it is, connected or not, for the
//! live collections, see collection.rs: its node tree version moves whenever a node joins or leaves a node's children,
//! and its element tree version whenever an element does. These move as the child is linked or unlinked, before any
//! step that could run script follows.

use super::node_core::COLLECTION_ATTRIBUTE_TYPE_COUNT;
use super::node_core::NodePointer;
use super::node_core::TreeVersions;
use super::node_ref::NodeRef;
use crate::dom::entry_node::EntryNode;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

#[cfg(not(test))]
mod last_stamp {
    use core::cell::UnsafeCell;

    use crate::stage::MainThread;

    /// The last stamp handed out.
    #[repr(transparent)]
    struct LastStamp(UnsafeCell<u64>);

    // SAFETY: Only the main thread reads or writes the stamp. Rust checks the token, and compiled getters
    //         check the receiver for a collection class that is only exposed on the main thread.
    unsafe impl Sync for LastStamp {}

    static LAST_STAMP: LastStamp = LastStamp(UnsafeCell::new(0));
    static LAST_GARBAGE_COLLECTION_STAMP: LastStamp = LastStamp(UnsafeCell::new(0));

    /// The stable address at which a compiled collection length getter on the main thread can read the stamp.
    pub fn last_stamp_address() -> *const u64 {
        LAST_STAMP.0.get().cast_const()
    }

    #[inline(always)]
    pub(super) fn get(_main_thread: &MainThread<'_>) -> u64 {
        // SAFETY: Only the main thread reaches the stamp, see LastStamp.
        unsafe { *LAST_STAMP.0.get() }
    }

    #[inline(always)]
    pub(super) fn set(_main_thread: &mut MainThread<'_>, stamp: u64) {
        // SAFETY: Only the main thread reaches the stamp, see LastStamp, and nothing borrows it across this.
        unsafe { *LAST_STAMP.0.get() = stamp };
    }

    #[inline(always)]
    pub(super) fn of_last_garbage_collection(_main_thread: &MainThread<'_>) -> u64 {
        // SAFETY: Only the main thread reaches the stamp, see LastStamp.
        unsafe { *LAST_GARBAGE_COLLECTION_STAMP.0.get() }
    }

    #[inline(always)]
    pub(super) fn set_of_last_garbage_collection(_main_thread: &mut MainThread<'_>, stamp: u64) {
        // SAFETY: Only the main thread reaches the stamp, see LastStamp, and nothing borrows it across this.
        unsafe { *LAST_GARBAGE_COLLECTION_STAMP.0.get() = stamp };
    }
}

#[cfg(not(test))]
pub use last_stamp::last_stamp_address;

// NB: Unit tests run on many threads, each of which stands in for the main thread of its own DOM.
#[cfg(test)]
mod last_stamp {
    use core::cell::Cell;

    use crate::stage::MainThread;

    std::thread_local! {
        static LAST_STAMP: Cell<u64> = const { Cell::new(0) };
        static LAST_GARBAGE_COLLECTION_STAMP: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) fn get(_main_thread: &MainThread<'_>) -> u64 {
        LAST_STAMP.get()
    }

    pub(super) fn set(_main_thread: &mut MainThread<'_>, stamp: u64) {
        LAST_STAMP.set(stamp);
    }

    pub(super) fn of_last_garbage_collection(_main_thread: &MainThread<'_>) -> u64 {
        LAST_GARBAGE_COLLECTION_STAMP.get()
    }

    pub(super) fn set_of_last_garbage_collection(_main_thread: &mut MainThread<'_>, stamp: u64) {
        LAST_GARBAGE_COLLECTION_STAMP.set(stamp);
    }
}

/// The parent whose children are watched, if any, and the last stamp when that began, see watch_child_list().
type WatchedChildList = (Option<NodePointer>, u64);

#[cfg(not(test))]
mod watched_child_list {
    use core::cell::Cell;

    use super::WatchedChildList;

    #[repr(transparent)]
    struct Watched(Cell<WatchedChildList>);

    // SAFETY: Only the main thread, which alone has nodes, reads or writes it.
    unsafe impl Sync for Watched {}

    static WATCHED: Watched = Watched(Cell::new((None, 0)));

    #[inline(always)]
    pub(super) fn get() -> WatchedChildList {
        WATCHED.0.get()
    }

    #[inline(always)]
    pub(super) fn set(watched: WatchedChildList) {
        WATCHED.0.set(watched);
    }
}

// NB: See last_stamp for unit tests.
#[cfg(test)]
mod watched_child_list {
    use core::cell::Cell;

    use super::WatchedChildList;

    std::thread_local! {
        static WATCHED: Cell<WatchedChildList> = const { Cell::new((None, 0)) };
    }

    pub(super) fn get() -> WatchedChildList {
        WATCHED.get()
    }

    pub(super) fn set(watched: WatchedChildList) {
        WATCHED.set(watched);
    }
}

/// A stamp no tree has had before.
#[inline(always)]
pub(super) fn take_next_stamp(main_thread: &mut MainThread<'_>) -> u64 {
    let stamp = last_stamp::get(main_thread) + 1;
    last_stamp::set(main_thread, stamp);
    stamp
}

/// The last stamp handed out, which moves whenever any version that takes stamps does.
#[inline(always)]
pub(super) fn last_stamp(main_thread: &MainThread<'_>) -> u64 {
    last_stamp::get(main_thread)
}

/// The stamp the last garbage collection of the main thread's heap took. A cache that holds nodes without keeping them
/// alive reads none of them once it finds that its own stamp is older, as the collection may have freed them.
#[inline(always)]
pub(super) fn last_garbage_collection_stamp(main_thread: &MainThread<'_>) -> u64 {
    last_stamp::of_last_garbage_collection(main_thread)
}

/// Takes a stamp for a garbage collection, see last_garbage_collection_stamp().
pub(super) fn did_collect_garbage(main_thread: &mut MainThread<'_>) {
    let stamp = take_next_stamp(main_thread);
    last_stamp::set_of_last_garbage_collection(main_thread, stamp);
}

/// Tells the caches that hold nodes without keeping them alive that the heap of the main thread is collecting garbage.
/// The heap calls this once it has found the cells that are dead, and before it frees any of them.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_did_collect_garbage() {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    did_collect_garbage(&mut main_thread);
}

/// Calls `f` with the counters that count the changes to the tree `node` is in: those of its document while it is
/// connected, otherwise those of its root where that is a DocumentFragment, or those its root's node document keeps for
/// the trees whose root is an element. A tree whose root cannot have children has none.
#[inline(always)]
fn with_tree_versions<R>(node: NodeRef, f: impl FnOnce(Option<&TreeVersions>) -> R) -> R {
    if node.is_connected() {
        return f(node.document().tree_versions());
    }
    let root = node.root();
    match root.is_element() {
        true => f(Some(root.document_core().element_rooted_tree_versions())),
        false => f(root.tree_versions()),
    }
}

/// The version of the tree `node` is in that `version` reads from its counters, see with_tree_versions(), or 0 for a
/// tree that has none.
#[inline(always)]
fn tree_version(node: NodeRef, version: impl FnOnce(&TreeVersions) -> u64) -> u64 {
    with_tree_versions(node, |versions| versions.map_or(0, version))
}

/// Moves a version of the tree `node` is in to a new stamp, which `set_version` stores in its counters, see
/// with_tree_versions(). A tree that has none has no version to move.
#[inline(always)]
fn bump_tree_version(main_thread: &mut MainThread<'_>, node: NodeRef, set_version: impl FnOnce(&TreeVersions, u64)) {
    with_tree_versions(node, |versions| {
        if let Some(versions) = versions {
            set_version(versions, take_next_stamp(main_thread));
        }
    });
}

/// The DOM tree version of the tree `node` is in, see tree_version().
#[inline(always)]
pub(crate) fn dom_tree_version(node: NodeRef) -> u64 {
    tree_version(node, TreeVersions::dom_tree_version)
}

/// The character data version of the tree `node` is in, see tree_version().
#[inline(always)]
pub(crate) fn character_data_version(node: NodeRef) -> u64 {
    tree_version(node, TreeVersions::character_data_version)
}

/// The later of the DOM tree version and the character data version of the tree `node` is in, which moves whenever
/// either does, see tree_version().
#[inline(always)]
pub(crate) fn later_version(node: NodeRef) -> u64 {
    tree_version(node, |versions| {
        versions.dom_tree_version().max(versions.character_data_version())
    })
}

/// Moves the node tree version of `parent`'s node document, and its element tree version if `elements_changed`, as a
/// node joins or leaves `parent`'s children.
#[inline(always)]
pub(super) fn child_list_changed(main_thread: &mut MainThread<'_>, parent: NodeRef, elements_changed: bool) {
    let stamp = take_next_stamp(main_thread);
    parent.document_core().set_tree_versions(stamp, elements_changed);
    if watched_child_list::get().0 == Some(parent.pointer()) {
        watched_child_list::set((None, 0));
    }
}

/// Watches the children of `parent` for changes from now on, in place of those watched before, and answers what
/// child_list_is_unchanged() takes to tell whether any came.
pub(super) fn watch_child_list(main_thread: &MainThread<'_>, parent: NodeRef) -> u64 {
    let stamp = last_stamp(main_thread);
    watched_child_list::set((Some(parent.pointer()), stamp));
    stamp
}

/// Whether the children of `parent` are still those they were when watch_child_list() answered `watch` for it. Also
/// answers false where others are watched since.
pub(super) fn child_list_is_unchanged(_main_thread: &MainThread<'_>, parent: NodeRef, watch: u64) -> bool {
    watched_child_list::get() == (Some(parent.pointer()), watch)
}

/// Moves both versions of the tree `node` heads to a new stamp, as `node` is adopted into another document, so that a
/// cache that read them before the tree left the counters of that document finds it changed on its return. The same
/// goes for the node tree version, the element tree version and the collection attribute versions of the document the
/// tree joins, which the live collections in the tree follow.
pub(super) fn tree_joined_another_document(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let stamp = take_next_stamp(main_thread);
    let document = node.document_core();
    document.set_tree_versions(stamp, true);
    for attribute_type in 0..COLLECTION_ATTRIBUTE_TYPE_COUNT {
        document.set_collection_attribute_version(attribute_type, stamp);
    }
    with_tree_versions(node, |versions| {
        if let Some(versions) = versions {
            versions.set_dom_tree_version(stamp);
            versions.set_character_data_version(stamp);
        }
    });
}

/// Moves the DOM tree version of the tree `node` is in.
#[inline(always)]
pub(crate) fn bump_dom_tree_version(main_thread: &mut MainThread<'_>, node: NodeRef) {
    bump_tree_version(main_thread, node, TreeVersions::set_dom_tree_version);
}

/// Moves the character data version of the tree `node` is in.
#[inline(always)]
pub(super) fn bump_character_data_version(main_thread: &mut MainThread<'_>, node: NodeRef) {
    bump_tree_version(main_thread, node, TreeVersions::set_character_data_version);
}

/// Moves the DOM tree version of the tree `node` is in, for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_bump_dom_tree_version(node: EntryNode<'_>) {
    let (mut main_thread, node) = node.enter();
    bump_dom_tree_version(&mut main_thread, node);
}

/// See [`dom_tree_version`], for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_dom_tree_version(node: EntryNode<'_>) -> u64 {
    let (_, node) = node.enter();
    dom_tree_version(node)
}

/// See [`character_data_version`], for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_character_data_version(node: EntryNode<'_>) -> u64 {
    let (_, node) = node.enter();
    character_data_version(node)
}

/// Starts both version counters of the tree `shadow_root` heads over, with a stamp no tree has had, as it leaves the
/// document whose counters its tree followed while it was connected.
pub(super) fn restart_tree_versions(main_thread: &mut MainThread<'_>, shadow_root: NodeRef) {
    let stamp = take_next_stamp(main_thread);
    let versions = shadow_root
        .tree_versions()
        .expect("a shadow root is a DocumentFragment");
    versions.set_dom_tree_version(stamp);
    versions.set_character_data_version(stamp);
}

/// Starts the node and element tree versions of `document`, and the versions of its trees whose root is an element, with
/// a stamp no document has had, as C++ constructs it, so that what a cache found under another document's versions is
/// never taken to hold under this one's, and no version of the latter trees equals a version of the document's tree.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_start_tree_versions_of_document(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    let stamp = take_next_stamp(&mut main_thread);
    let document_core = document.document_core();
    document_core.set_tree_versions(stamp, true);
    let element_rooted_tree_versions = document_core.element_rooted_tree_versions();
    element_rooted_tree_versions.set_dom_tree_version(stamp);
    element_rooted_tree_versions.set_character_data_version(stamp);
}

#[cfg(test)]
mod tests {
    use super::super::links::insert_child;
    use super::super::node_core::NodeType;
    use super::super::test_tree;
    use super::*;

    #[test]
    fn a_watch_ends_with_a_change_to_the_children_of_the_parent_or_another_watch() {
        let mut main_thread = MainThread::for_test();
        let [parent, other_parent, child, other_child] =
            [NodeType::ELEMENT_NODE; 4].map(|node_type| NodeRef::from(test_tree::node(&main_thread, node_type)));

        let watch = watch_child_list(&main_thread, parent);
        insert_child(&mut main_thread, other_parent, other_child, None);
        assert!(child_list_is_unchanged(&main_thread, parent, watch));
        assert!(!child_list_is_unchanged(&main_thread, other_parent, watch));
        insert_child(&mut main_thread, parent, child, None);
        assert!(!child_list_is_unchanged(&main_thread, parent, watch));

        let watch = watch_child_list(&main_thread, parent);
        watch_child_list(&main_thread, other_parent);
        assert!(!child_list_is_unchanged(&main_thread, parent, watch));
    }

    #[test]
    fn a_change_moves_the_version_of_the_tree_it_is_in_only() {
        let mut main_thread = MainThread::for_test();
        let [root, other_root] = [NodeType::DOCUMENT_FRAGMENT_NODE; 2]
            .map(|node_type| NodeRef::from(test_tree::node(&main_thread, node_type)));
        let child = NodeRef::from(test_tree::node(&main_thread, NodeType::ELEMENT_NODE));
        insert_child(&mut main_thread, root, child, None);
        let before = (dom_tree_version(root), dom_tree_version(other_root));

        bump_dom_tree_version(&mut main_thread, child);
        assert_ne!(dom_tree_version(root), before.0);
        assert_eq!(dom_tree_version(child), dom_tree_version(root));
        assert_eq!(dom_tree_version(other_root), before.1);
        assert_eq!(dom_tree_version(root), last_stamp(&main_thread));
    }

    #[test]
    fn trees_whose_root_is_an_element_share_the_versions_their_document_keeps_for_them() {
        let mut main_thread = MainThread::for_test();
        let [document, other_document] =
            [NodeType::DOCUMENT_NODE; 2].map(|node_type| test_tree::node(&main_thread, node_type));
        let [root, child, sibling_root, other_root] =
            [NodeType::ELEMENT_NODE; 4].map(|node_type| test_tree::node(&main_thread, node_type));
        for node in [root, child, sibling_root] {
            test_tree::set_document(node, document);
        }
        test_tree::set_document(other_root, other_document);
        let [document, root, child, sibling_root, other_root] =
            [document, root, child, sibling_root, other_root].map(NodeRef::from);
        insert_child(&mut main_thread, root, child, None);
        let before = (dom_tree_version(document), dom_tree_version(other_root));

        bump_dom_tree_version(&mut main_thread, child);
        assert_eq!(dom_tree_version(child), last_stamp(&main_thread));
        assert_eq!(later_version(root), last_stamp(&main_thread));
        assert_eq!(dom_tree_version(sibling_root), last_stamp(&main_thread));
        assert_eq!(dom_tree_version(document), before.0);
        assert_eq!(dom_tree_version(other_root), before.1);
    }

    #[test]
    fn a_tree_whose_root_cannot_have_children_has_no_version() {
        let mut main_thread = MainThread::for_test();
        let text = NodeRef::from(test_tree::node(&main_thread, NodeType::TEXT_NODE));
        let stamp = last_stamp(&main_thread);
        bump_dom_tree_version(&mut main_thread, text);
        assert_eq!(dom_tree_version(text), 0);
        assert_eq!(last_stamp(&main_thread), stamp);
    }
}
