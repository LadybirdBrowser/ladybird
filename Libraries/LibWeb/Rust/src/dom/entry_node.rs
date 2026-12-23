/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes that C++ lends an FFI entry point, as types that carry what the entry point needs to know of them, so that
//! an entry point that takes them has no contract of its own to state, and needs no unsafe code to use them.
//!
//! C++ sees both as a `DOM::Node const*`, never null, and only C++ makes them: no safe code in this crate can. A value
//! of either exists only for the length of a call that C++ makes on the main thread, and names a node that is live for
//! that call.

use super::node::NodeCell;
use super::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::OnMainThread;
use core::marker::PhantomData;

/// The node that C++ enters Rust with, which is also the proof that it did so on the main thread, while no code holds a
/// read handle to the DOM.
///
/// An entry point takes at most one, by value, and turns it into the main thread token of the call. It can be neither
/// copied nor cloned, so a call gets one token, whose borrows keep read handles apart from code that changes the DOM.
#[repr(transparent)]
pub struct EntryNode<'call> {
    cell: &'call NodeCell,
    // NB: The marker makes the node neither Send nor Sync, whatever the cell is.
    not_send_or_sync: PhantomData<*const ()>,
}

/// What EntryNode::enter() shows the main thread token, which only this module makes.
#[derive(Clone, Copy)]
struct Entered(PhantomData<*const ()>);

// SAFETY: Only made from an EntryNode, which exists only on the main thread, and neither Send nor Sync.
unsafe impl OnMainThread for Entered {}

impl EntryNode<'_> {
    /// The main thread token of the call, and the node as code that changes the DOM holds it.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'static>, NodeRef) {
        let main_thread = MainThread::of(Entered(PhantomData));
        // SAFETY: C++ enters Rust with a live node.
        let node = unsafe { NodeRef::from_cell(self.cell, &main_thread) };
        (main_thread, node)
    }
}

/// A further node that C++ lends an entry point, beside the [`EntryNode`].
#[repr(transparent)]
pub struct LentNode {
    cell: NodeCell,
}

impl LentNode {
    /// The node as code that changes the DOM holds it.
    #[inline(always)]
    pub(crate) fn hold(&self, main_thread: &MainThread<'_>) -> NodeRef {
        // SAFETY: C++ lends a live node.
        unsafe { NodeRef::from_cell(&self.cell, main_thread) }
    }
}
