/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Weak references to nodes, and timers that hold one.

use std::ptr::NonNull;
use std::rc::Rc;

use ak::time::Duration;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libgc_api::WeakImpl;

use super::node::NodeCell;
use super::node_ref::NodeRef;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A weak reference to a node, which does not keep the node alive.
#[derive(Clone)]
pub(crate) struct WeakNode(WeakImpl);

impl WeakNode {
    pub(crate) fn new(node: NodeRef) -> Self {
        Self::of_cell(node.cell())
    }

    pub(crate) fn of_cell(node: &NodeCell) -> Self {
        // SAFETY: A node is a live GC cell for as long as it is borrowed.
        Self(unsafe { WeakImpl::for_cell(NonNull::from(node).cast()) })
    }

    /// The node, if it is still alive.
    pub(crate) fn get(&self) -> Option<NodeRef> {
        // SAFETY: The weak reference names a live node, or none once it died.
        self.0
            .cell()
            .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast::<NodeCell>()) })
    }

    /// Runs `steps` for the node, if it is still alive, for a callback of the event loop.
    pub(crate) fn with_live(&self, steps: impl FnOnce(&mut MainThread<'_>, NodeRef)) {
        if let Some(node) = self.get() {
            // SAFETY: A weak reference to a node is only held on the main thread.
            steps(&mut unsafe { main_thread() }, node);
        }
    }
}

/// A timer that runs its steps with a node, unless that was collected.
pub(crate) struct NodeTimer {
    pub(crate) timer: Timer,
    _node: Rc<WeakNode>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeats {
    No,
    Yes,
}

impl NodeTimer {
    pub(crate) fn new(
        node: NodeRef,
        interval_in_milliseconds: i64,
        repeats: Repeats,
        steps: fn(&mut MainThread<'_>, NodeRef),
    ) -> Self {
        let node = Rc::new(WeakNode::new(node));
        let event_loop = CoreEventLoop::current();
        let weak = LoopBoundWeak::new(event_loop.clone(), Rc::downgrade(&node));
        let interval = Duration::from_milliseconds(interval_in_milliseconds);
        let on_timeout = move || {
            if let Some(node) = weak.upgrade() {
                node.with_live(steps);
            }
        };
        let timer = match repeats {
            Repeats::No => Timer::create_single_shot(event_loop, interval, on_timeout),
            Repeats::Yes => Timer::create_repeating(event_loop, interval, on_timeout),
        };
        Self { timer, _node: node }
    }
}
