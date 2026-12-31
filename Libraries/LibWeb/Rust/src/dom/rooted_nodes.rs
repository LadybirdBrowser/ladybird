/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lists of nodes that hold across calls into C++, for the DOM algorithms that collect nodes before they run steps that
//! can allocate, run script or change the tree.
//!
//! A `NodeRef` lives only on the stack, see node_ref.rs, so code that needs more nodes than it can name in local
//! variables keeps them in a [`RootedNodes`]: a list whose storage C++ roots. C++ embeds the list's
//! [`RootedNodeListCore`] in a DOM::RootedNodeList, which it makes in the frame of the entry point that calls into
//! Rust, and which registers with the heap as a root for as long as that frame lives. The heap reads the nodes of the
//! list from the core, so every node the list holds is alive and stays in place, even where nothing else refers to it,
//! such as a node the algorithm has removed from its tree. Rust code that C++ does not call, such as the Rust bindings,
//! makes its list with [`with_rooted_node_list`] instead, which the heap finds through a stack of such lists.
//!
//! The list's storage is a buffer Rust allocates, grows and frees. That is memory the collector does not scan, but it
//! reads the nodes in it through the root, which is what the rule for holding nodes asks of a list of them.

use core::cell::Cell;
use core::marker::PhantomData;
use core::mem::ManuallyDrop;

use super::node_ref::NodeRef;
use crate::stage::MainThreadToken;

/// The storage of a list of nodes that C++ roots, which DOM::RootedNodeList embeds. Rust alone writes it. C++ only reads
/// the nodes as it hands them to the heap as roots, and has Rust free the storage as it destroys the list.
#[repr(C)]
pub struct RootedNodeListCore {
    /// The nodes, as many as the length, in a buffer with room for the capacity.
    nodes: Cell<*mut NodeRef>,
    length: Cell<usize>,
    capacity: Cell<usize>,
}

const _: () = assert!(size_of::<RootedNodeListCore>() == 24 && align_of::<RootedNodeListCore>() == 8);

impl RootedNodeListCore {
    /// The storage of an empty list.
    #[inline(always)]
    const fn empty() -> Self {
        Self {
            nodes: Cell::new(core::ptr::null_mut()),
            length: Cell::new(0),
            capacity: Cell::new(0),
        }
    }

    /// The buffer as the vector it was made from.
    ///
    /// # Safety
    ///
    /// The caller must not let both the vector and the core free the buffer.
    unsafe fn vector(&self) -> ManuallyDrop<Vec<NodeRef>> {
        let nodes = self.nodes.get();
        if nodes.is_null() {
            return ManuallyDrop::new(Vec::new());
        }
        // SAFETY: The buffer was made from a vector of this length and capacity, see set_vector().
        ManuallyDrop::new(unsafe { Vec::from_raw_parts(nodes, self.length.get(), self.capacity.get()) })
    }

    fn set_vector(&self, mut vector: ManuallyDrop<Vec<NodeRef>>) {
        self.nodes.set(vector.as_mut_ptr());
        self.length.set(vector.len());
        self.capacity.set(vector.capacity());
    }

    /// Frees the storage, and leaves the list empty.
    fn destroy(&self) {
        // SAFETY: The buffer is not read again.
        drop(ManuallyDrop::into_inner(unsafe { self.vector() }));
        self.set_vector(ManuallyDrop::new(Vec::new()));
    }
}

/// A list of nodes that C++ roots, see the module. The nodes it hands out are valid for as long as it holds them, and
/// can be held on the stack as any `NodeRef` beyond that.
pub struct RootedNodes<'a> {
    core: &'a RootedNodeListCore,
    // NB: The marker makes the list neither Send nor Sync, as it holds nodes.
    _marker: PhantomData<*mut u8>,
}

impl<'a> RootedNodes<'a> {
    /// The list whose storage is `core`.
    ///
    /// # Safety
    ///
    /// `core` must be the core of a DOM::RootedNodeList that lives for `'a`, which nothing else reads or writes for
    /// `'a`, but the heap as it gathers its roots.
    #[inline(always)]
    pub(crate) unsafe fn from_core(core: &'a RootedNodeListCore) -> Self {
        Self {
            core,
            _marker: PhantomData,
        }
    }

    /// This list, for as long as it is borrowed.
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> RootedNodes<'_> {
        // SAFETY: The list of the core lives for longer, and this is borrowed for as long as the answer lives.
        unsafe { RootedNodes::from_core(self.core) }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.core.length.get()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The node at `index`, which must be less than the length.
    #[inline(always)]
    pub fn get(&self, index: usize) -> NodeRef {
        assert!(index < self.len(), "the index is less than the length");
        // SAFETY: The buffer holds as many nodes as the length.
        unsafe { *self.core.nodes.get().add(index) }
    }

    /// The nodes, for as long as the list is borrowed, during which nothing pushes to it.
    #[inline(always)]
    pub fn as_slice(&self) -> &[NodeRef] {
        // SAFETY: The buffer holds as many nodes as the length, which only this list writes, and the borrow of the list
        //         keeps it from writing them.
        unsafe { ak::slice_from_raw_parts(self.core.nodes.get(), self.len()) }
    }

    /// The last node, which the list must have.
    #[inline(always)]
    pub fn last(&self) -> NodeRef {
        self.get(self.len() - 1)
    }

    #[inline(always)]
    pub fn push(&mut self, node: NodeRef) {
        if self.len() == self.core.capacity.get() {
            return self.push_slow(node);
        }
        // SAFETY: The buffer has room for one more node, which the heap reads only once the length counts it.
        unsafe { self.core.nodes.get().add(self.len()).write(node) };
        self.core.length.set(self.len() + 1);
    }

    #[inline(never)]
    fn push_slow(&mut self, node: NodeRef) {
        // OPTIMIZATION: A list is short-lived, so its first buffer has room for more nodes than that of a vector, which
        //               saves most lists from moving to a larger one.
        const FIRST_CAPACITY: usize = 16;
        // SAFETY: The core keeps the buffer the vector grows into, and the old one is not read again.
        let mut vector = unsafe { self.core.vector() };
        if vector.capacity() == 0 {
            vector.reserve_exact(FIRST_CAPACITY);
        }
        vector.push(node);
        self.core.set_vector(vector);
    }

    /// Makes room for `additional` more nodes, so that pushing that many does not grow the buffer again.
    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        if self.core.capacity.get() - self.len() >= additional {
            return;
        }
        // SAFETY: The core keeps the buffer the vector grows into, and the old one is not read again.
        let mut vector = unsafe { self.core.vector() };
        vector.reserve(additional);
        self.core.set_vector(vector);
    }

    /// Swaps the nodes at `a` and `b`, which must be less than the length.
    #[inline(always)]
    pub fn swap(&mut self, a: usize, b: usize) {
        assert!(a < self.len() && b < self.len(), "the indices are less than the length");
        // SAFETY: The buffer holds as many nodes as the length.
        unsafe { core::ptr::swap(self.core.nodes.get().add(a), self.core.nodes.get().add(b)) };
    }

    /// Keeps the nodes that `keep` answers true for, in their order. `keep` must not push to the list.
    pub(crate) fn retain(&mut self, keep: impl Fn(NodeRef) -> bool) {
        let mut kept = 0;
        for index in 0..self.len() {
            if keep(self.get(index)) {
                self.swap(kept, index);
                kept += 1;
            }
        }
        self.truncate(kept);
    }

    /// Sorts the nodes by `compare`, which must not push to the list.
    pub(crate) fn sort_unstable_by(&mut self, compare: impl FnMut(&NodeRef, &NodeRef) -> core::cmp::Ordering) {
        // SAFETY: The core keeps the buffer of the vector, whose nodes only change places.
        unsafe { self.core.vector() }.sort_unstable_by(compare);
    }

    /// How many nodes the list has room for.
    #[inline(always)]
    pub(crate) fn capacity(&self) -> usize {
        self.core.capacity.get()
    }

    /// Lets go of every node, and frees the storage.
    pub(crate) fn clear_and_free(&mut self) {
        self.core.destroy();
    }

    /// Keeps the first `length` nodes, and lets go of the rest.
    #[inline(always)]
    pub fn truncate(&mut self, length: usize) {
        if length < self.len() {
            self.core.length.set(length);
        }
    }
}

/// A list of nodes that Rust code makes in a frame of its own, which with_rooted_node_list() links into the stack of
/// such lists while it lives. The heap gathers the nodes of every list on that stack as roots, through the one
/// DOM::RustRootedNodeLists that C++ registers with the heap of the main thread, which reads the stack from
/// rust_dom_rust_rooted_node_lists().
#[repr(C)]
pub struct RustRootedNodeList {
    pub core: RootedNodeListCore,
    /// The list made before this one, which outlives it, or null for the one at the bottom of the stack.
    pub next: *const RustRootedNodeList,
}

/// The stack of the lists that Rust code makes in frames of its own, see RustRootedNodeList.
#[cfg(not(test))]
#[repr(transparent)]
struct RustRootedNodeListStack(Cell<*const RustRootedNodeList>);

// SAFETY: Only the main thread, which alone has nodes, reads or writes the stack.
#[cfg(not(test))]
unsafe impl Sync for RustRootedNodeListStack {}

#[cfg(not(test))]
static RUST_ROOTED_NODE_LISTS: RustRootedNodeListStack =
    RustRootedNodeListStack(Cell::new(&raw const ELEMENTS_OF_ELEMENT_QUEUES.0));

#[cfg(not(test))]
#[inline(always)]
fn rust_rooted_node_lists() -> *const RustRootedNodeList {
    RUST_ROOTED_NODE_LISTS.0.get()
}

#[cfg(not(test))]
#[inline(always)]
fn set_rust_rooted_node_lists(list: *const RustRootedNodeList) {
    RUST_ROOTED_NODE_LISTS.0.set(list);
}

// NB: Unit tests run on many threads at once, each of which is the main thread of its test.
#[cfg(test)]
std::thread_local! {
    static RUST_ROOTED_NODE_LISTS: Cell<*const RustRootedNodeList> =
        const { Cell::new(&raw const ELEMENTS_OF_ELEMENT_QUEUES.0) };
}

#[cfg(test)]
fn rust_rooted_node_lists() -> *const RustRootedNodeList {
    RUST_ROOTED_NODE_LISTS.get()
}

#[cfg(test)]
fn set_rust_rooted_node_lists(list: *const RustRootedNodeList) {
    RUST_ROOTED_NODE_LISTS.set(list);
}

/// A list of nodes that lives as long as the process, at the bottom of the stack.
struct LastingRootedNodeList(RustRootedNodeList);

// SAFETY: Only the main thread, which alone has nodes, reads or writes the list.
unsafe impl Sync for LastingRootedNodeList {}

/// See [`elements_of_element_queues`].
static ELEMENTS_OF_ELEMENT_QUEUES: LastingRootedNodeList = LastingRootedNodeList(RustRootedNodeList {
    core: RootedNodeListCore::empty(),
    next: core::ptr::null(),
});

/// The elements of the element queues of the custom element reactions stack, see html/custom_element_reactions.rs,
/// which alone uses the list, and never through two of these at once.
#[inline(always)]
pub(crate) fn elements_of_element_queues(_main_thread: &crate::stage::MainThread<'_>) -> RootedNodes<'static> {
    // SAFETY: The list lives as long as the process, in the stack that the heap gathers its roots from.
    unsafe { RootedNodes::from_core(&ELEMENTS_OF_ELEMENT_QUEUES.0.core) }
}

/// Runs `steps` with an empty list of nodes, which roots the nodes pushed to it for as long as `steps` run, and answers
/// what they answer. This is how Rust code that C++ does not call, such as the Rust bindings, makes the list that C++
/// otherwise makes as a DOM::RootedNodeList.
///
/// # Safety
///
/// The call must be made on the main thread.
#[inline(always)]
pub(crate) unsafe fn with_rooted_node_list<R>(steps: impl FnOnce(&mut RootedNodes<'_>) -> R) -> R {
    let list = RustRootedNodeList {
        core: RootedNodeListCore::empty(),
        next: rust_rooted_node_lists(),
    };
    // NB: The list stays in place until it leaves the stack below, as nothing moves it.
    set_rust_rooted_node_lists(&raw const list);
    // SAFETY: The list lives for the call, and only `steps` use it, but the heap as it gathers its roots.
    let result = steps(&mut unsafe { RootedNodes::from_core(&list.core) });
    set_rust_rooted_node_lists(list.next);
    list.core.destroy();
    result
}

/// Runs `steps` with the main thread and an empty list of nodes, which roots the nodes pushed to it for as long as
/// `steps` run, and answers what they answer, as [`with_rooted_node_list`] does.
#[inline(always)]
pub(crate) fn with_rooted_nodes<'host, T: MainThreadToken<'host>, R>(
    main_thread: &mut T,
    steps: impl FnOnce(&mut T, &mut RootedNodes<'_>) -> R,
) -> R {
    // SAFETY: The main thread is the one that holds `main_thread`.
    unsafe { with_rooted_node_list(|list| steps(main_thread, list)) }
}

/// The innermost list that Rust code made in a frame of its own, the top of the stack of them, or the list at the bottom
/// of the stack, see elements_of_element_queues(), for DOM::RustRootedNodeLists as it gathers the roots of the heap.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_rust_rooted_node_lists() -> *const RustRootedNodeList {
    rust_rooted_node_lists()
}

/// Frees the storage of `core`, for DOM::RootedNodeList as it is destroyed.
///
/// # Safety
///
/// `core` must be the core of a DOM::RootedNodeList that is being destroyed, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_rooted_node_list_destroy(core: &RootedNodeListCore) {
    core.destroy();
}

#[cfg(test)]
impl RootedNodeListCore {
    pub(crate) fn for_test() -> Self {
        Self::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::super::node_core::NodeType;
    use super::super::test_tree;
    use super::*;
    use crate::stage::MainThread;

    #[test]
    fn a_rooted_list_holds_the_nodes_pushed_to_it() {
        let main_thread = MainThread::for_test();
        let nodes: [NodeRef; 5] =
            core::array::from_fn(|_| NodeRef::from(test_tree::node(&main_thread, NodeType::TEXT_NODE)));
        let core = RootedNodeListCore::for_test();
        // SAFETY: Nothing else reads the core.
        let mut list = unsafe { RootedNodes::from_core(&core) };
        assert!(list.is_empty());
        for node in nodes {
            list.push(node);
        }
        assert_eq!(list.len(), 5);
        assert!((0..5).all(|index| list.get(index) == nodes[index]));
        list.truncate(2);
        assert_eq!(list.len(), 2);
        assert_eq!(list.last(), nodes[1]);
        list.push(nodes[4]);
        assert_eq!(list.last(), nodes[4]);
        // SAFETY: The list is not used again.
        unsafe { rust_dom_rooted_node_list_destroy(&core) };
        assert_eq!(core.length.get(), 0);
    }
}
