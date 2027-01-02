/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rare data of a node: the state that few nodes have, in one allocation that the node makes as it first keeps
//! something in it, and that lives until the node is destroyed.

use core::cell::OnceCell;

use libgc_api::Trace;
use libgc_api::visitor::EdgeStores;
use libsnapshot_rust::SnapshotInParts;

use super::element_core::ElementRareCore;
use super::mutation_observers::RegisteredObserverList;
use super::rare_extras::RareExtrasField;
use super::trace::WrappableMember;
use crate::stage::MainThread;

#[derive(Default, SnapshotInParts)]
pub(crate) struct RareData {
    /// https://dom.spec.whatwg.org/#registered-observer-list
    #[snapshot(refused = "a MutationObserver that observes a node")]
    pub(super) registered_observer_list: RegisteredObserverList,
    /// The state of the node that is in one more allocation, see rare_extras.rs.
    #[snapshot(in_parts)]
    pub(super) extras: RareExtrasField,
    /// The collection of the childNodes attribute, where it was asked for.
    #[snapshot(made_again = "by its attribute, see objects_of_attributes()")]
    pub(super) child_nodes: WrappableMember,
    /// The collection of the children attribute, where it was asked for.
    #[snapshot(made_again = "by its attribute, see objects_of_attributes()")]
    pub(super) children: WrappableMember,
    /// What only an element keeps.
    #[snapshot(in_parts)]
    pub(super) element: ElementRareCore,
}

// NB: Many elements have rare data only for their class list.
const _: () = assert!(size_of::<RareData>() == 48);

/// The field of a node that owns its rare data, and is null before the node has any.
#[derive(Default, SnapshotInParts)]
#[repr(transparent)]
pub struct RareDataField(#[snapshot(in_parts)] OnceCell<Box<RareData>>);

const _: () = assert!(size_of::<RareDataField>() == 8 && align_of::<RareDataField>() == 8);

impl Drop for RareDataField {
    #[inline]
    fn drop(&mut self) {
        if let Some(data) = self.0.take() {
            free_rare_state(data);
        }
    }
}

/// Frees state that few nodes have, out of line, so that little code destroys the many nodes that have none.
#[cold]
pub(super) fn free_rare_state<T>(state: Box<T>) {
    drop(state);
}

// SAFETY: Visits every member of the rare data. Only the DOM algorithms change it while the node lives, and it is freed
//         as the node is destroyed, never in a finalizer.
unsafe impl Trace for RareDataField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(data) = self.0.get() else {
            return;
        };
        // NB: The rare data, which is outside the heap, is stored into all over, so a node that has some stays
        //     remembered.
        // SAFETY: The field is in a live node, which is traced on the thread that owns its heap once it has rare data.
        unsafe { libgc_api::member::remember(self) };
        // SAFETY: See above.
        unsafe { visitor.visit_owned_slots(&data.registered_observer_list) };
        data.extras.trace(visitor);
        data.child_nodes.trace(visitor);
        data.children.trace(visitor);
        data.element.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: trace() dirties the field while there is rare data, so every minor collection visits such a node.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl RareDataField {
    /// Whether the node has no rare data.
    #[inline(always)]
    pub(crate) fn is_null(&self) -> bool {
        self.0.get().is_none()
    }

    /// The rare data of the node, if it has any.
    #[inline(always)]
    pub(super) fn get<'a>(&self) -> Option<&'a RareData> {
        // SAFETY: The rare data neither moves nor goes away while its node lives, which whoever reads it keeps alive.
        self.0
            .get()
            .map(|data| unsafe { &*core::ptr::from_ref::<RareData>(data) })
    }

    /// The rare data of the node, which it is given if it has none yet.
    #[inline(always)]
    pub(super) fn ensure<'a>(&self, _main_thread: &MainThread<'_>) -> &'a RareData {
        if let Some(data) = self.get() {
            return data;
        }
        // NB: From here on, the node dirties itself whenever it is traced.
        // SAFETY: The field is in a live node, which only the main thread uses.
        unsafe { libgc_api::member::remember(self) };
        self.0.get_or_init(Box::default);
        self.get().expect("the node has rare data")
    }

    /// The size of the memory outside the heap that the rare data holds, of what can grow large in it.
    pub(super) fn external_memory_size(&self) -> usize {
        self.0
            .get()
            .map_or(0, |data| data.registered_observer_list.external_memory_size())
    }
}
