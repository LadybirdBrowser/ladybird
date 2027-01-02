/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Weak references to nodes, and timers that hold one.

use crate::dom::page_snapshot::is_none;
use std::any::Any;
use std::cell::Cell;
use std::ptr::NonNull;
use std::rc::Rc;

use ak::time::Duration;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libgc_api::WeakImpl;

use super::node::NodeCell;
use super::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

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

    /// Runs `steps`, which run no script, for the node, if it is still alive.
    pub(crate) fn with_live(&self, steps: impl FnOnce(&mut MainThread<'_>, NodeRef)) {
        if let Some(node) = self.get() {
            // SAFETY: A weak reference to a node is only held on the main thread.
            steps(&mut unsafe { main_thread() }, node);
        }
    }

    /// Runs `steps`, which can run script, for the node, if it is still alive.
    ///
    /// # Safety
    ///
    /// Only a callback that runs where script may run can call this: one of the event loop, or one that is only called
    /// by code that takes the token for that itself. Nothing up the stack may be changing a tree.
    pub(crate) unsafe fn with_live_for_script(&self, steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef)) {
        if let Some(node) = self.get() {
            // SAFETY: A weak reference to a node is only held on the main thread, and the caller guarantees the rest.
            steps(&mut unsafe { may_run_script() }, node);
        }
    }
}

/// A timer that runs its steps with a node, unless that was collected.
pub(crate) struct NodeTimer {
    pub(crate) timer: Timer,
    /// The weak node and the steps, which the callback of the timer holds weakly.
    _node_and_steps: Rc<dyn Any>,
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
        steps: impl Fn(&mut MayRunScript<'_>, NodeRef) + 'static,
    ) -> Self {
        let node_and_steps = Rc::new((WeakNode::new(node), steps));
        let event_loop = CoreEventLoop::current();
        let weak = LoopBoundWeak::new(event_loop.clone(), Rc::downgrade(&node_and_steps));
        let interval = Duration::from_milliseconds(interval_in_milliseconds);
        let on_timeout = move || {
            if let Some(node_and_steps) = weak.upgrade() {
                let (node, steps) = &*node_and_steps;
                // SAFETY: The event loop runs the callback of a timer.
                unsafe { node.with_live_for_script(steps) };
            }
        };
        let timer = match repeats {
            Repeats::No => Timer::create_single_shot(event_loop, interval, on_timeout),
            Repeats::Yes => Timer::create_repeating(event_loop, interval, on_timeout),
        };
        Self {
            timer,
            _node_and_steps: node_and_steps,
        }
    }
}

/// A field of a document that holds a timer, or null.
#[derive(Default)]
pub struct NodeTimerField(Cell<Option<Box<NodeTimer>>>);

impl libsnapshot_rust::field::AtRest for NodeTimerField {
    fn is_at_rest(&self) -> bool {
        is_none(&self.0)
    }
}

impl NodeTimerField {
    pub(crate) fn set(&self, timer: NodeTimer) {
        self.0.set(Some(Box::new(timer)));
    }

    pub(crate) fn is_set(&self) -> bool {
        let timer = self.0.take();
        let is_set = timer.is_some();
        self.0.set(timer);
        is_set
    }

    pub(crate) fn start(&self) {
        if let Some(timer) = self.0.take() {
            timer.timer.start();
            self.0.set(Some(timer));
        }
    }

    /// Lets go of the timer, which never runs its steps then.
    pub(crate) fn clear(&self) {
        self.0.take();
    }
}
