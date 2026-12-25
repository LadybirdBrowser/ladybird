/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! State that a cell keeps in memory of its own outside the heap. That memory has no cards, so a store into it has to
//! dirty a card of the cell instead. The slots here can only be stored into through the Owned that holds them, which is
//! a field of the cell, and which dirties the card that it is in itself. The macros store_owned!() and
//! borrow_owned_mut!() do this, and take the path of the slot in the state, so that they cannot reach the state of
//! another cell.

use core::cell::{Cell, OnceCell, Ref, RefCell};

use super::defer_gc::DeferGc;
use super::gc_ref_cell::{GcRefMut, ref_cell_for_trace};
use super::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::vm::Vm;

/// A box of state that a cell owns, made when the cell first needs it.
///
/// Its edge stores are recorded if nothing in the state can change but its OwnedSlots and OwnedRefCells. A Member or a
/// GcRefCell in there would record nothing, so with one of them every minor collection visits the cell.
pub struct Owned<T>(OnceCell<Box<T>>);

impl<T> Owned<T> {
    pub const fn empty() -> Self {
        Self(OnceCell::new())
    }

    #[inline(always)]
    pub fn get(&self) -> Option<&T> {
        self.0.get().map(Box::as_ref)
    }

    /// The state, which `init` makes now if there is none.
    pub fn get_or_init(&self, init: impl FnOnce() -> T) -> &T {
        if let Some(state) = self.get() {
            return state;
        }
        let state = self.0.get_or_init(|| Box::new(init()));
        // NB: `init` may have collected garbage, so this comes after it.
        self.record_store();
        state
    }

    /// The state, for building the cell.
    pub fn get_mut_or_init(&mut self, init: impl FnOnce() -> T) -> &mut T {
        self.get_or_init(init);
        self.0.get_mut().expect("the state was just made")
    }

    /// Stores `value` into the slot that `slot` finds in the state, which there must be. Use store_owned!() instead.
    ///
    /// # Safety
    ///
    /// The slot must be in the state itself, not in that of another cell that the state refers to.
    pub unsafe fn store_at<V: Copy>(&self, slot: impl for<'a> FnOnce(&'a T) -> &'a OwnedSlot<V>, value: V) {
        let slot = slot(self.get().expect("there is state to store into"));
        self.record_store();
        slot.0.set(value);
    }

    /// Borrows what the OwnedRefCell that `part` finds in the state holds, as GcRefCell::borrow_mut() does. There must be
    /// state. Use borrow_owned_mut!() instead.
    ///
    /// # Safety
    ///
    /// The OwnedRefCell must be in the state itself, not in that of another cell that the state refers to.
    pub unsafe fn borrow_mut_at<'a, V>(
        &'a self,
        vm: &'a Vm,
        part: impl for<'b> FnOnce(&'b T) -> &'b OwnedRefCell<V>,
    ) -> GcRefMut<'a, V> {
        let state = self.get().expect("there is state to borrow from");
        let defer_gc = DeferGc::new(vm);
        self.record_store();
        GcRefMut::new(part(state).0.borrow_mut(), defer_gc)
    }

    #[inline(always)]
    fn record_store(&self) {
        // SAFETY: An Owned in the heap is in a live cell of the heap of this thread, as it is borrowed.
        unsafe { libgc_api::member::remember(self) };
    }
}

/// Stores a value into an OwnedSlot in the state of an Owned, which there must be: `store_owned!(self.state => caches[index]
/// .data, value)`. The path names fields and variables that index them, so it cannot call Owned::get() to get to the
/// state of another cell. It can follow a reference to a cell that has an OwnedSlot as a field of its own, but no minor
/// collection skips such a cell.
macro_rules! store_owned {
    ($owned:expr => $first:ident $([$first_index:ident])? $(. $field:ident $([$index:ident])?)*, $value:expr $(,)?) => {
        match (&$owned, $value) {
            // SAFETY: See above.
            (owned, value) => unsafe {
                owned.store_at(|state| &state.$first $([$first_index])? $(.$field $([$index])?)*, value)
            },
        }
    };
}
pub(crate) use store_owned;

/// Borrows an OwnedRefCell in the state of an Owned mutably, which there must be: `borrow_owned_mut!(vm, self.state =>
/// sites)`. The path is like that of store_owned!().
#[cfg_attr(not(feature = "jit"), allow(unused_macros))]
macro_rules! borrow_owned_mut {
    ($vm:expr, $owned:expr => $first:ident $([$first_index:ident])? $(. $field:ident $([$index:ident])?)* $(,)?) => {
        match ($vm, &$owned) {
            // SAFETY: See store_owned!().
            (vm, owned) => unsafe {
                owned.borrow_mut_at(vm, |state| &state.$first $([$first_index])? $(.$field $([$index])?)*)
            },
        }
    };
}
#[cfg_attr(not(feature = "jit"), allow(unused_imports))]
pub(crate) use borrow_owned_mut;

// SAFETY: Traces the state.
unsafe impl<T: Trace> Trace for Owned<T> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(state) = self.get() {
            // SAFETY: The cell owns the state, which nothing replaces, and only the destructor of the cell frees it.
            //         Slots in it only change through self, which no code does during a collection.
            unsafe { visitor.visit_owned_slots(state) };
        }
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores().in_owned_state()
    }
}

/// A slot in the state of an Owned, which only the Owned can store into.
#[derive(Default)]
#[repr(transparent)]
pub struct OwnedSlot<T>(Cell<T>);

impl<T: Copy> OwnedSlot<T> {
    pub const fn new(value: T) -> Self {
        Self(Cell::new(value))
    }

    #[inline(always)]
    pub fn get(&self) -> T {
        self.0.get()
    }
}

// SAFETY: Traces the current value, in place.
unsafe impl<T: Copy + Trace> Trace for OwnedSlot<T> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the value while it is traced, since the mutator waits for tracing to end.
        unsafe { &*self.0.as_ptr() }.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores().in_slot_of_owned_state()
    }
}

/// Interior mutability for a part of the state of an Owned, which only the Owned can borrow mutably.
#[derive(Default)]
pub struct OwnedRefCell<T>(RefCell<T>);

impl<T> OwnedRefCell<T> {
    pub fn borrow(&self) -> Ref<'_, T> {
        self.0.borrow()
    }
}

// SAFETY: Traces the current value.
unsafe impl<T: Trace> Trace for OwnedRefCell<T> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the value while a collection traces it.
        unsafe { ref_cell_for_trace(&self.0) }.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores().in_slot_of_owned_state()
    }
}
