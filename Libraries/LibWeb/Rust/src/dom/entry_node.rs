/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes and other objects that C++ lends an FFI entry point, as types that carry what the entry point needs to
//! know of them, so that an entry point that takes them has no contract of its own to state, and needs no unsafe code
//! to use them.
//!
//! C++ sees each as a pointer to the object, such as a `DOM::Node const*`, never null, and only C++ makes them: no safe
//! code in this crate can. A value exists only for the length of a call that C++ makes on the main thread, and names an
//! object that is live for that call.
//!
//! An entry point takes at most one of the types whose `enter()` gives the main thread token of the call, by value. None
//! of them can be copied or cloned, so a call gets one token.

use super::collection::CollectionCell;
use super::event_target::EventTargetCell;
use super::event_target::EventTargetRef;
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::range::RangeCell;
use crate::render_state::DocumentHost;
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

/// What enter() shows the main thread token, which only this module makes.
#[derive(Clone, Copy)]
struct Entered(PhantomData<*const ()>);

// SAFETY: Only made from the entry types here, which exist only on the main thread, and neither Send nor Sync.
unsafe impl OnMainThread for Entered {}

impl EntryNode<'_> {
    /// The main thread token of the call, and the node as code that changes the DOM holds it.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'static>, NodeRef) {
        let main_thread = MainThread::of(Entered(PhantomData));
        let node = NodeRef::from_cell(self.cell, &main_thread);
        (main_thread, node)
    }
}

/// The event target that C++ enters Rust with, see [`EntryNode`].
#[repr(transparent)]
pub struct EntryEventTarget<'call> {
    cell: &'call EventTargetCell,
    not_send_or_sync: PhantomData<*const ()>,
}

impl EntryEventTarget<'_> {
    /// The main thread token of the call, and the event target as code that changes the DOM holds it.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'static>, EventTargetRef) {
        let main_thread = MainThread::of(Entered(PhantomData));
        let event_target = EventTargetRef::from_cell(self.cell, &main_thread);
        (main_thread, event_target)
    }
}

/// The range that C++ enters Rust with, see [`EntryNode`].
#[repr(transparent)]
pub struct EntryRange<'call> {
    cell: &'call RangeCell,
    not_send_or_sync: PhantomData<*const ()>,
}

impl<'call> EntryRange<'call> {
    /// The main thread token of the call, and the range.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'static>, &'call RangeCell) {
        (MainThread::of(Entered(PhantomData)), self.cell)
    }
}

/// The collection that C++ enters Rust with, see [`EntryNode`].
#[repr(transparent)]
pub struct EntryCollection<'call> {
    cell: &'call CollectionCell,
    not_send_or_sync: PhantomData<*const ()>,
}

impl<'call> EntryCollection<'call> {
    /// The main thread token of the call, and the collection.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'static>, &'call CollectionCell) {
        (MainThread::of(Entered(PhantomData)), self.cell)
    }
}

/// The document host that C++ enters Rust with, on the thread of its document, see [`EntryNode`]. An entry point that
/// takes a host and a node, and reaches the host through its main thread token, enters with the host.
#[repr(transparent)]
pub struct EntryHost<'call> {
    host: &'call DocumentHost,
    not_send_or_sync: PhantomData<*const ()>,
}

impl<'call> EntryHost<'call> {
    /// The main thread token of the call, through which the host is reached, and the host.
    #[inline(always)]
    pub(crate) fn enter(self) -> (MainThread<'call>, &'call DocumentHost) {
        (MainThread::of_host(Entered(PhantomData), self.host), self.host)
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
        NodeRef::from_cell(&self.cell, main_thread)
    }
}
