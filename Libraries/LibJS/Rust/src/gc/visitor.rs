/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The visitor and Trace of libgc_api, which the runtime's pointer types plug into.

use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::visitor::{CellPointer, MemberSlot, NanBoxedValue};
pub use libgc_api::visitor::{CellSlots, EdgeStores, SlotKind, Trace, Visitor};

use crate::layout::cell::Gc;
use crate::layout::member::{Member, NullableMember, RecordedCell, RecordedOnceCell};
use crate::layout::value::Value;

// SAFETY: A Gc is a non-null pointer to the start of a live cell.
unsafe impl<T: ?Sized> CellPointer for Gc<T> {
    #[inline(always)]
    fn cell_address(self) -> NonNull<c_void> {
        self.as_non_null().cast()
    }
}

// SAFETY: A member is a compressed pointer to a live cell in a u32.
unsafe impl<T> MemberSlot for Member<T> {
    #[inline(always)]
    fn slot(&self) -> *const u32 {
        core::ptr::from_ref(self).cast()
    }

    #[inline(always)]
    fn cell_address(&self) -> Option<NonNull<c_void>> {
        Some(self.get().as_non_null().cast())
    }
}

// SAFETY: A nullable member is 0 or a compressed pointer to a live cell in a u32.
unsafe impl<T> MemberSlot for NullableMember<T> {
    #[inline(always)]
    fn slot(&self) -> *const u32 {
        core::ptr::from_ref(self).cast()
    }

    #[inline(always)]
    fn cell_address(&self) -> Option<NonNull<c_void>> {
        self.get().map(|cell| cell.as_non_null().cast())
    }
}

// SAFETY: A Value is a NaN-boxed u64 as LibGC decodes it.
unsafe impl NanBoxedValue for Value {
    #[inline(always)]
    fn cell_address(&self) -> Option<NonNull<c_void>> {
        self.is_cell().then(|| self.as_cell().as_non_null().cast())
    }
}

/// The slots in the first `size` bytes of `cell`, which tracing the cell visits (see CellSlots).
pub fn record_cell_slots<T>(cell: Gc<T>, size: usize) -> CellSlots {
    // SAFETY: The cell is live and of the class whose trace this is, and stays where it is during the trace.
    unsafe {
        libgc_api::visitor::record_cell_slots(
            cell.as_non_null().cast(),
            size,
            super::class::is_in_heap_region,
            super::class::class_of(cell).trace,
        )
    }
}

// SAFETY: The header holds no cells.
unsafe impl Trace for crate::layout::cell::CellHeader {
    #[inline(always)]
    fn trace(&self, _: &mut Visitor<'_>) {}

    fn edge_stores() -> EdgeStores {
        // SAFETY: The header is numbers.
        unsafe { EdgeStores::assume_no_edges() }
    }
}

// SAFETY: A Gc reaches exactly its cell.
unsafe impl<T> Trace for Gc<T> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // NB: The Gc is visited where it is, so that a collection that moves its cell rewrites it if it is in a cell.
        //     Elsewhere, such as on the stack or in malloc memory, it keeps its cell where it is.
        visitor.visit_slot(self);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: A Gc has no interior mutability.
        unsafe { EdgeStores::assume_immutable() }
    }
}

// SAFETY: Reaches exactly the Script or the Module, if any.
unsafe impl Trace for crate::layout::execution_context::ScriptOrModule {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        match self {
            Self::Empty => {}
            Self::Script(script) => script.trace(visitor),
            Self::Module(module) => module.trace(visitor),
        }
    }

    fn edge_stores() -> EdgeStores {
        EdgeStores::of_parts([
            Gc::<crate::script::Script>::edge_stores(),
            Gc::<crate::runtime::module::Module>::edge_stores(),
        ])
    }
}

// SAFETY: A member reaches exactly its cell.
unsafe impl<T> Trace for Member<T> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_member(self);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: store_member() records every store.
        unsafe { EdgeStores::assume_recorded() }
    }
}

// SAFETY: A nullable member reaches exactly its cell, if it has one.
unsafe impl<T> Trace for NullableMember<T> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_member(self);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: store_member() records every store.
        unsafe { EdgeStores::assume_recorded() }
    }
}

// SAFETY: LibGC decodes the value and visits its cell, if it has one.
unsafe impl Trace for Value {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_values(core::slice::from_ref(self));
    }

    #[inline(always)]
    fn trace_slice<'c>(values: &'c [Self], visitor: &mut Visitor<'c>) {
        visitor.visit_values(values);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: A Value has no interior mutability.
        unsafe { EdgeStores::assume_immutable() }
    }
}

// SAFETY: Forwards to the value once it exists.
unsafe impl<T: Trace> Trace for RecordedOnceCell<T> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(value) = self.get() {
            value.trace(visitor);
        }
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores().in_recording_slot()
    }
}

// SAFETY: Forwards to the current value, in place, so that a collection that moves cells can update a slot in it.
unsafe impl<T: Copy + Trace> Trace for RecordedCell<T> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the value while it is traced, since the mutator waits for tracing to end.
        unsafe { &*self.as_ptr() }.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores().in_recording_slot()
    }
}
