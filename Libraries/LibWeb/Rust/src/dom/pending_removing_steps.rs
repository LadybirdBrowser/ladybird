/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The removing steps that can run script, between the removal of a subtree and the time they run.
//!
//! AD-HOC: The spec runs the removing steps of a subtree in tree order. But the steps of some classes can run script,
//! and that script can change the tree, and insert the nodes again whose steps haven't run yet. So the steps of those
//! classes wait until all other steps of the subtree have run. And before a node is inserted or adopted, those of its
//! shadow-including inclusive descendants that still wait run first, so that no node is ever inserted while it has
//! removing steps left to run.
//!
//! The steps that wait live in the frame that removes their subtree, which links them to those of the frames below it.

use super::element_steps::run_class_removing_steps;
use super::hooks::IsSubtreeRoot;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::queries::is_shadow_including_inclusive_descendant_of;
use crate::stage::MainThread;
use core::cell::Cell;
use smallvec::SmallVec;

struct PendingRemovingSteps {
    /// The nodes whose steps wait, in tree order, which the frame that made this keeps alive.
    nodes: *const [NodeRef],
    started: SmallVec<[Cell<bool>; 8]>,
    subtree_root: NodeRef,
    old_ancestor: NodeRef,
    old_root: NodeRef,
    /// The steps that waited already when this subtree was removed, or null.
    outer: *const PendingRemovingSteps,
}

#[cfg(not(test))]
mod innermost {
    use core::cell::Cell;

    use super::PendingRemovingSteps;

    #[repr(transparent)]
    struct Innermost(Cell<*const PendingRemovingSteps>);

    // SAFETY: Only the main thread, which alone has nodes, reads or writes the pointer.
    unsafe impl Sync for Innermost {}

    static INNERMOST: Innermost = Innermost(Cell::new(core::ptr::null()));

    #[inline(always)]
    pub(super) fn get() -> *const PendingRemovingSteps {
        INNERMOST.0.get()
    }

    #[inline(always)]
    pub(super) fn set(steps: *const PendingRemovingSteps) {
        INNERMOST.0.set(steps);
    }
}

// NB: Unit tests run on many threads, each of which stands in for the main thread of its own DOM.
#[cfg(test)]
mod innermost {
    use core::cell::Cell;

    use super::PendingRemovingSteps;

    std::thread_local! {
        static INNERMOST: Cell<*const PendingRemovingSteps> = const { Cell::new(core::ptr::null()) };
    }

    pub(super) fn get() -> *const PendingRemovingSteps {
        INNERMOST.get()
    }

    pub(super) fn set(steps: *const PendingRemovingSteps) {
        INNERMOST.set(steps);
    }
}

impl PendingRemovingSteps {
    /// Runs the steps that still wait, of those nodes that `should_run` answers true for. Answers whether it ran any.
    fn run(&self, main_thread: &mut MainThread<'_>, should_run: impl Fn(NodeRef) -> bool) -> bool {
        let mut ran_any = false;
        for (index, started) in self.started.iter().enumerate() {
            // SAFETY: The frame that made this keeps the nodes alive and in place.
            let node = unsafe { &*self.nodes }[index];
            if started.get() || !should_run(node) {
                continue;
            }
            started.set(true);
            ran_any = true;
            let is_subtree_root = if node == self.subtree_root {
                IsSubtreeRoot::Yes
            } else {
                IsSubtreeRoot::No
            };
            run_class_removing_steps(main_thread, node, is_subtree_root, self.old_ancestor, self.old_root);
        }
        ran_any
    }
}

/// Whether the removing steps of the class of `node` can run script: Those of a navigable container destroy its child
/// navigable. And those of an option or a selectedcontent can take the clone of an option, which can hold one, out of
/// the tree.
pub(super) fn class_removing_steps_can_run_script(node: NodeRef) -> bool {
    let class = node.class_id();
    class.is_a(NodeClassId::NavigableContainer)
        || matches!(
            class,
            NodeClassId::HTMLOptionElement | NodeClassId::HTMLSelectedContentElement
        )
}

/// Runs the removing steps of the classes of `nodes`, which left `old_ancestor` with the subtree of `subtree_root`.
/// Script that they run can have some of them run earlier, see [`finish_pending_removing_steps`].
///
/// Can run script, allocate and change the tree. The caller must root the nodes.
pub(super) fn run_removing_steps_that_can_run_script(
    main_thread: &mut MainThread<'_>,
    nodes: &[NodeRef],
    subtree_root: NodeRef,
    old_ancestor: NodeRef,
    old_root: NodeRef,
) {
    let steps = PendingRemovingSteps {
        nodes,
        started: nodes.iter().map(|_| Cell::new(false)).collect(),
        subtree_root,
        old_ancestor,
        old_root,
        outer: innermost::get(),
    };
    innermost::set(&raw const steps);
    steps.run(main_thread, |_| true);
    innermost::set(steps.outer);
}

/// Runs the removing steps that still wait of `node` and its shadow-including descendants, for a caller that is about to
/// insert or adopt `node`.
///
/// Can run script, allocate and change the tree, but only where script that removing steps run called the caller.
// NB: The steps of other nodes go on waiting, since removing steps insert nodes themselves, such as the label of a
//     select element as one of its options leaves, and mustn't run those of the next option in the middle of that.
#[inline(always)]
pub(super) fn finish_pending_removing_steps(main_thread: &mut MainThread<'_>, node: NodeRef) {
    if !innermost::get().is_null() {
        finish_pending_removing_steps_slow(main_thread, node);
    }
}

#[cold]
fn finish_pending_removing_steps_slow(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // OPTIMIZATION: Most nodes that are inserted here are text, which has no such descendants.
    if node.first_child().is_none() && node.shadow_root().is_none() && !class_removing_steps_can_run_script(node) {
        return;
    }
    // NB: Script that the steps run can move further nodes whose steps wait below node.
    let mut ran_any = true;
    while ran_any {
        ran_any = false;
        let mut pending = innermost::get();
        while !pending.is_null() {
            // SAFETY: The steps live in a frame below this one, which unlinks them before it returns.
            let steps = unsafe { &*pending };
            ran_any |= steps.run(main_thread, |waiting| {
                is_shadow_including_inclusive_descendant_of(waiting, node)
            });
            pending = steps.outer;
        }
    }
}
