/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The node directory, which hands out the unique IDs of nodes and finds a node by its unique ID.
//!
//! Every node the style engine hears of gets an identity as it connects, so handing one out and giving it up again are
//! paid per element. The directory is a slab: an identity names a slot and the generation the slot was at when it was
//! handed out, so an identity outliving its node never names the node that takes the slot next. Freed slots are taken
//! again oldest first, which spreads the generations over every slot, and an identity stays within what a JavaScript
//! number holds exactly, as the ones handed to devtools and WebDriver clients are read. Slot 0 names no node, so a node
//! holds 0 until it is named, and ends the list of free slots.
//!
//! A node keeps its slot in its NodePrefix. A slot holds its node as a plain pointer, which the node's finalizer clears
//! as it frees the slot, so it never names a dead node.

use crate::dom::entry_node::EntryNode;
use core::cell::UnsafeCell;
use core::ptr::NonNull;

use super::node::NodeCell;
use super::node_ref::NodeRef;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

/// The highest generation of a slot, after which it starts again at 1, so that an identity fits in 53 bits.
const MAX_GENERATION: u32 = (1 << 21) - 1;

#[derive(Clone, Copy)]
struct Slot {
    /// The node the slot names, while it is taken.
    node: Option<NonNull<NodeCell>>,
    generation: u32,
    /// The free slot freed after this one, while this one is free.
    next_free: u32,
}

const FREE_SLOT: Slot = Slot {
    node: None,
    generation: 0,
    next_free: 0,
};

struct Directory {
    slots: Vec<Slot>,
    /// The ends of the list of free slots, oldest first.
    oldest_free: u32,
    newest_free: u32,
}

/// The directory, which only the main thread touches.
#[repr(transparent)]
struct MainThreadDirectory(UnsafeCell<Directory>);

// SAFETY: Only the main thread reads or writes the directory, which every function that does proves with its token.
unsafe impl Sync for MainThreadDirectory {}

static DIRECTORY: MainThreadDirectory = MainThreadDirectory(UnsafeCell::new(Directory {
    slots: Vec::new(),
    oldest_free: 0,
    newest_free: 0,
}));

fn directory<'a>(_main_thread: &'a mut MainThread<'_>) -> &'a mut Directory {
    // SAFETY: The token is borrowed mutably for as long as the directory is, see MainThreadDirectory.
    let directory = unsafe { &mut *DIRECTORY.0.get() };
    if directory.slots.is_empty() {
        // NB: Slot 0 names no node.
        directory.slots.push(FREE_SLOT);
    }
    directory
}

/// The unique ID of the slot at `index`.
fn unique_id_of_slot(directory: &Directory, index: u32) -> i64 {
    (i64::from(directory.slots[index as usize].generation) << 32) | i64::from(index)
}

/// The unique ID of `node`, if it was asked for before.
pub(crate) fn unique_id_if_named(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<i64> {
    let slot = node.node_directory_slot().get();
    (slot != 0).then(|| unique_id_of_slot(directory(main_thread), slot))
}

/// The unique ID of `node`, which takes a slot of the directory the first time it is asked for.
pub(crate) fn unique_id(main_thread: &mut MainThread<'_>, node: NodeRef) -> i64 {
    let directory = directory(main_thread);
    let node_slot = node.node_directory_slot();
    if node_slot.get() != 0 {
        return unique_id_of_slot(directory, node_slot.get());
    }
    let mut index = directory.oldest_free;
    if index != 0 {
        directory.oldest_free = directory.slots[index as usize].next_free;
        if directory.oldest_free == 0 {
            directory.newest_free = 0;
        }
    } else {
        index = u32::try_from(directory.slots.len()).expect("the node directory has fewer than 2^32 slots");
        directory.slots.push(FREE_SLOT);
    }
    let slot = &mut directory.slots[index as usize];
    // NB: A generation is never zero, so neither is an identity.
    slot.generation = (slot.generation % MAX_GENERATION) + 1;
    slot.node = Some(NonNull::from(node.cell()));
    node_slot.set(index);
    unique_id_of_slot(directory, index)
}

/// Frees the slot of `node`, which LibGC is finalizing, if it has one.
///
/// NB: The node keeps the index of the slot, so that a finalizer that runs after this still reads the unique ID the
///     node had.
#[inline]
pub(super) fn free_slot(main_thread: &mut MainThread<'_>, node: NodeRef) {
    let index = node.node_directory_slot().get();
    if index == 0 {
        return;
    }
    let directory = directory(main_thread);
    let slot = &mut directory.slots[index as usize];
    slot.node = None;
    slot.next_free = 0;
    if directory.newest_free != 0 {
        directory.slots[directory.newest_free as usize].next_free = index;
    } else {
        directory.oldest_free = index;
    }
    directory.newest_free = index;
}

/// The unique ID of `node`, for DOM::Node.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_node_unique_id(node: EntryNode<'_>) -> i64 {
    let (mut main_thread, node) = node.enter();
    unique_id(&mut main_thread, node)
}

/// The node whose unique ID is `unique_id`, or null where no live node has it, for DOM::Node.
///
/// # Safety
///
/// The call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_node_from_unique_id(unique_id: i64) -> Option<NonNull<NodeCell>> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    live_node_slot(&mut main_thread, unique_id)
}

/// The unique ID of `node`, if it is an element, or else of the element around it, which can be the host of its shadow
/// tree.
pub fn unique_id_of_closest_element(cx: impl OnMainThread, node: &NodeCell) -> Option<i64> {
    let (mut main_thread, node) = crate::dom::bindings::main_thread_and_node(cx, node);
    core::iter::successors(Some(node), |node| node.parent().or_else(|| node.host()))
        .find(|node| node.is_element())
        .map(|element| unique_id(&mut main_thread, element))
}

/// The unique ID of `node`.
pub fn unique_id_of(on_main_thread: impl OnMainThread, node: &NodeCell) -> i64 {
    let (mut main_thread, node) = crate::dom::bindings::main_thread_and_node(on_main_thread, node);
    unique_id(&mut main_thread, node)
}

/// The node whose unique ID is `unique_id`, or none where no live node has it.
pub fn live_node_from_unique_id(on_main_thread: impl OnMainThread, unique_id: i64) -> Option<NodeRef> {
    node_from_unique_id(&mut MainThread::of(on_main_thread), unique_id)
}

fn live_node_slot(main_thread: &mut MainThread<'_>, unique_id: i64) -> Option<NonNull<NodeCell>> {
    let index = (unique_id & 0xffff_ffff) as usize;
    let generation = (unique_id >> 32) as u32;
    let directory = directory(main_thread);
    let slot = directory.slots.get(index)?;
    if slot.generation != generation {
        return None;
    }
    slot.node
}

/// The node whose unique ID is `unique_id`, or none where no live node has it.
pub(crate) fn node_from_unique_id(main_thread: &mut MainThread<'_>, unique_id: i64) -> Option<NodeRef> {
    let cell = live_node_slot(main_thread, unique_id)?;
    // SAFETY: The directory names only live nodes: a node leaves it as LibGC finalizes the node.
    Some(unsafe { NodeRef::from_cell(cell.as_ref(), main_thread) })
}
