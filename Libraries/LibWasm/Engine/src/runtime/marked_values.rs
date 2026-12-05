/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lists of values that the collector of a store's heap traces while they live, so that an embedder can hold
//! references the store hands it, or that it hands the store, across code that collects garbage.

use super::heap::TRACE_NONE;
#[cfg(feature = "libgc")]
use super::heap::Visitor;
use super::{Store, Value};
use crate::types::ValType;
use core::ptr::NonNull;
#[cfg(feature = "libgc")]
use std::cell::RefCell;
#[cfg(feature = "libgc")]
use std::rc::Rc;

#[derive(Default)]
struct List {
    values: Vec<Value>,
    /// How the collector follows each value, as one of the TRACE_* kinds of heap.rs.
    traces: Vec<u8>,
}

/// The lists of a store's values that live, which the store's root traces.
#[cfg(feature = "libgc")]
#[derive(Default)]
pub(super) struct MarkedLists(RefCell<Vec<NonNull<List>>>);

#[cfg(feature = "libgc")]
impl MarkedLists {
    pub(super) fn trace(&self, visitor: &Visitor) {
        for list in self.0.borrow().iter() {
            // SAFETY: A list is live while it is registered, and only changes where nothing collects.
            let list = unsafe { list.as_ref() };
            for (value, &trace) in list.values.iter().zip(&list.traces) {
                if let Value::Ref(bits) = *value {
                    visitor.visit_value(bits, trace);
                }
            }
        }
    }
}

/// Values of a store that its heap's collector keeps alive, each as its type says, while the list and the store live.
pub struct MarkedValues {
    /// The list this value owns, which its registration with the store reads through this same pointer.
    list: NonNull<List>,
    /// Whether the list was made for a store, which a list must be to hold references.
    of_store: bool,
    #[cfg(feature = "libgc")]
    lists: Option<Rc<MarkedLists>>,
}

impl Default for MarkedValues {
    fn default() -> Self {
        Self {
            list: allocate_list(),
            of_store: false,
            #[cfg(feature = "libgc")]
            lists: None,
        }
    }
}

fn allocate_list() -> NonNull<List> {
    NonNull::from(Box::leak(Box::new(List::default())))
}

impl MarkedValues {
    /// An empty list of values of `store`.
    pub fn new(store: &Store) -> Self {
        let list = allocate_list();
        #[cfg(feature = "libgc")]
        let lists = store.heap.gc().map(|_| {
            let lists = store.roots.marked_lists.clone();
            lists.0.borrow_mut().push(list);
            lists
        });
        #[cfg(not(feature = "libgc"))]
        let _ = store;
        Self {
            list,
            of_store: true,
            #[cfg(feature = "libgc")]
            lists,
        }
    }

    /// Values that are not references, which nothing needs to keep alive.
    pub fn without_references(values: &[Value]) -> Self {
        let mut list = Self::default();
        for &value in values {
            list.push(value, TRACE_NONE);
        }
        list
    }

    /// The values `values` of the types `types`.
    pub fn of_types(store: &Store, values: &[Value], types: &[ValType]) -> Self {
        debug_assert_eq!(values.len(), types.len());
        let mut list = Self::new(store);
        for (&value, &ty) in values.iter().zip(types) {
            list.push(value, store.trace_of(ty));
        }
        list
    }

    /// The values of the types `types` that `slots` hold as the operand stack does: the first one in the highest
    /// slots.
    pub fn from_operand_slots(store: &Store, types: &[ValType], slots: &[u64]) -> Self {
        let mut list = Self::new(store);
        let mut slot = slots.len();
        for &ty in types {
            slot -= ty.slot_count() as usize;
            list.push(Value::from_slots(ty, &slots[slot..]), store.trace_of(ty));
        }
        list
    }

    fn list(&self) -> &List {
        // SAFETY: This value owns the list, and what changes it takes this value mutably.
        unsafe { self.list.as_ref() }
    }

    fn list_mut(&mut self) -> &mut List {
        // SAFETY: This value owns the list, and the collector reads it only where nothing changes it.
        unsafe { self.list.as_mut() }
    }

    /// Appends a value, which the collector follows as `trace` (one of the TRACE_* kinds of heap.rs) says.
    pub fn push(&mut self, value: Value, trace: u8) {
        let is_reference = matches!(value, Value::Ref(_));
        assert!(
            self.of_store || !is_reference,
            "only a list made for a store holds references"
        );
        let list = self.list_mut();
        list.values.push(value);
        list.traces.push(if is_reference { trace } else { TRACE_NONE });
    }

    pub fn pop(&mut self) -> Option<Value> {
        let list = self.list_mut();
        list.traces.pop();
        list.values.pop()
    }

    /// The values, which nothing keeps alive from here on.
    pub fn into_vec(mut self) -> Vec<Value> {
        core::mem::take(&mut self.list_mut().values)
    }
}

impl core::ops::Deref for MarkedValues {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.list().values
    }
}

impl core::fmt::Debug for MarkedValues {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for MarkedValues {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Drop for MarkedValues {
    fn drop(&mut self) {
        #[cfg(feature = "libgc")]
        if let Some(lists) = &self.lists {
            let mut lists = lists.0.borrow_mut();
            let index = lists
                .iter()
                .rposition(|&list| list == self.list)
                .expect("a list is registered while it lives");
            lists.swap_remove(index);
        }
        // SAFETY: The list came from Box::leak(), and nothing reads it once it is no longer registered.
        drop(unsafe { Box::from_raw(self.list.as_ptr()) });
    }
}
