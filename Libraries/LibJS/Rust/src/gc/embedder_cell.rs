/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cells that hold values of an embedder's own types, which the embedder allocates from the heap of the VM and keeps
//! alive through the host data slots of its host objects, or through any other traced place.
//!
//! The runtime does not know the embedder's types, so their cells have no class id of their own: every one has the
//! id ClassId::EmbedderCell, and the class of a type, which the embedder defines once as a static, is told apart from
//! every other class by its address. The heap keeps the allocator of such a class by that address.

use core::ffi::c_void;
use core::marker::PhantomData;
use core::ops::Deref;
use core::ptr::NonNull;

use libgc_api::layout::MIN_CELL_SIZE;

use super::class::{Class, ExternalMemorySize, GcCell, class_of};
use super::class_id::ClassId;
use super::defer_gc::DeferGc;
use super::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, CellKind, Gc};

/// A value of an embedder's type in a cell of its own, which derefs to the value.
#[repr(C, align(8))]
pub struct EmbedderCell<T> {
    header: CellHeader,
    value: T,
}

const _: () = assert!(size_of::<EmbedderCell<()>>() == MIN_CELL_SIZE);
const _: () = assert!(size_of::<EmbedderCell<u8>>() == MIN_CELL_SIZE);
const _: () = assert!(size_of::<EmbedderCell<u16>>() == MIN_CELL_SIZE);
const _: () = assert!(size_of::<EmbedderCell<[u32; 3]>>() == 24);
const _: () = assert!(size_of::<EmbedderCell<u64>>() == 24);
const _: () = assert!(size_of::<EmbedderCell<[u64; 2]>>() == 32);

impl<T> EmbedderCell<T> {
    /// The offset of the value in the cell, for an embedder whose other language reads a field of the value.
    pub const VALUE_OFFSET: usize = core::mem::offset_of!(Self, value);
}

impl<T: EmbedderValue> EmbedderCell<T> {
    /// Gives a cell of RealmLoader::allocate_embedder_cell() its value.
    ///
    /// # Safety
    ///
    /// The cell must have none yet.
    pub unsafe fn fill(cell: Gc<Self>, value: T) {
        // SAFETY: The cell has room for the value, and the caller says that nothing is dropped here.
        unsafe { (&raw mut (*cell.as_ptr()).value).write(value) };
    }
}

impl<T> Deref for EmbedderCell<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

// SAFETY: The value is all the cell holds.
unsafe impl<T: Trace> Trace for EmbedderCell<T> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        (**self).trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        T::edge_stores()
    }
}

/// The class of the cells that hold values of one of the embedder's types, which the embedder defines once per type
/// as a static and names in the type's EmbedderValue implementation:
///
/// ```ignore
/// static THING_CLASS: EmbedderClass<Thing> = EmbedderClass::new("Thing");
///
/// impl EmbedderValue for Thing {
///     const CLASS: &'static EmbedderClass<Self> = &THING_CLASS;
/// }
/// ```
///
/// LibGC traces the cells of the class, and destroys those whose value has a destructor. It finalizes them only for a
/// class that with_finalize() gives a finalize entry, and counts memory they own outside the heap only for a class that
/// new_with_external_memory_size() or new_with_recorded_external_memory_size() creates.
pub struct EmbedderClass<T: 'static> {
    class: Class,
    _value: PhantomData<fn() -> T>,
}

impl<T: Trace + 'static> EmbedderClass<T> {
    pub const fn new(name: &'static str) -> Self {
        let mut class = Class::new::<EmbedderCell<T>>(name, ClassId::EmbedderCell, CellKind::Other, None, None, None);
        // The cell drops its value, so Class::new sees a type that needs dropping whatever the value is. A value that
        // has no destructor leaves the collector nothing to run when the cell dies.
        if !core::mem::needs_drop::<T>() {
            class.type_info.destroy = None;
        }
        Self {
            class,
            _value: PhantomData,
        }
    }

    pub const fn class(&'static self) -> &'static Class {
        &self.class
    }

    /// The class with a finalize entry, which LibGC calls with each dead cell of the class while every cell that dies
    /// in the collection is still intact, before it destroys any. The entry must not allocate.
    pub const fn with_finalize(mut self, finalize: unsafe extern "C" fn(cell: *mut c_void)) -> Self {
        self.class.type_info.finalize = Some(finalize);
        self
    }

    /// The class with its cells traced on the thread that owns their heap only, see Class::traced_on_owner_thread_only().
    pub const fn traced_on_owner_thread_only(mut self) -> Self {
        self.class = self.class.traced_on_owner_thread_only();
        self
    }
}

impl<T: Trace + ExternalMemorySize + 'static> EmbedderClass<T> {
    /// A class whose cells LibGC asks how much memory their values own outside the heap, which it counts towards the
    /// bytes that make it collect, as it asks a C++ cell that overrides Cell::external_memory_size(). Minor collections
    /// visit all the cells of the class, as nothing says whether the values dirty them when that amount changes.
    pub const fn new_with_external_memory_size(name: &'static str) -> Self {
        let mut class = Self::new(name);
        class.class.type_info.external_memory_size = Some(external_memory_size_of_value::<T>);
        class.class = class.class.with_unrecorded_stores();
        class
    }

    /// A class as new_with_external_memory_size() creates, but whose old cells minor collections can skip, and count
    /// with the amount they had when last visited, if the types of the fields say that every store of an edge is
    /// recorded.
    ///
    /// # Safety
    ///
    /// Every change to the result of ExternalMemorySize::external_memory_size() must dirty a card of the cell.
    pub const unsafe fn new_with_recorded_external_memory_size(name: &'static str) -> Self {
        let mut class = Self::new(name);
        class.class.type_info.external_memory_size = Some(external_memory_size_of_value::<T>);
        class
    }
}

/// The external_memory_size entry of a class that new_with_external_memory_size() or
/// new_with_recorded_external_memory_size() creates.
///
/// # Safety
///
/// Only LibGC calls it, with a cell of that class.
unsafe extern "C" fn external_memory_size_of_value<T: ExternalMemorySize>(cell: *const c_void) -> usize {
    // SAFETY: LibGC passes a cell of the class, whose value stays intact for the call.
    let cell = unsafe { &*cell.cast::<EmbedderCell<T>>() };
    (**cell).external_memory_size()
}

/// A type of the embedder whose values live in cells of their own.
pub trait EmbedderValue: Trace + Sized + 'static {
    const CLASS: &'static EmbedderClass<Self>;
}

// SAFETY: The cell is #[repr(C)] and starts with its header.
unsafe impl<T: EmbedderValue> GcCell for EmbedderCell<T> {
    const CLASS: &'static Class = T::CLASS.class();
}

impl<T: EmbedderValue> EmbedderClass<T> {
    /// Moves the value that `build` returns into a new cell of the class, as Heap::allocate() does.
    pub fn allocate(&'static self, vm: &Vm, build: impl FnOnce(&DeferGc<'_>) -> T) -> Gc<EmbedderCell<T>> {
        let allocator = vm.heap().embedder_class_allocator(&self.class);
        vm.heap().allocate_in(allocator, |defer_gc| EmbedderCell {
            header: CellHeader::for_class(&self.class),
            value: build(defer_gc),
        })
    }

    /// The cell behind the pointer, if it is a cell of this class.
    ///
    /// # Safety
    ///
    /// `cell` must be a live cell that an embedder class allocated, such as the host data of a host object the
    /// embedder created with such a cell, whose block therefore holds its class.
    pub unsafe fn downcast(&'static self, cell: NonNull<c_void>) -> Option<Gc<EmbedderCell<T>>> {
        // SAFETY: The caller passes a live cell of an embedder class.
        let cell = unsafe { Gc::<EmbedderCell<T>>::from_non_null(cell.cast()) };
        core::ptr::eq(class_of(cell), &raw const self.class).then_some(cell)
    }
}
