/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cells a document keeps weakly, such as its live ranges and its NodeIterators.
//!
//! C++ keeps a set of cells it allocates, the live ranges, as a DOM::WeakCellRegistry: a vector of GC::Weak pointers,
//! which the document allocates out of line as it registers the first cell of the set, and whose entries and size it
//! mirrors into the WeakCellSpan the registry holds whenever it changes them. The document's core holds a
//! WeakCellRegistryField that points at that span, or is null while the document has registered no cell of the set, so
//! that a document without live ranges, which is most of them, spends a pointer on the set and nothing more. The
//! vector is no root, so a cell in it dies as soon as nothing else keeps it alive, but the collector knows of each of
//! its weak pointers: it points one at the new address of a cell it moves, and nulls one whose cell dies. After every
//! collection, the registry drops the null entries, see WeakCellRegistry::remove_dead_cells().
//!
//! Rust only reads the entries, and only while nothing calls into C++, which could change the vector, or collect.
//!
//! A set of objects that Rust allocates, such as the NodeIterators, is a WeakCoreList instead, which Rust owns: a weak
//! reference to the cell of each object, with where in the cell the core sits that the DOM algorithms read.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::WeakImpl;

/// The entries of a DOM::WeakCellRegistry, as C++ mirrors them: a pointer to its first GC::Weak, each of which is a
/// pointer to the GC::WeakImpl that holds the address of its cell, or null once the cell is dead, and how many there are.
#[repr(C)]
pub struct WeakCellSpan {
    entries: Cell<*const *const c_void>,
    length: Cell<usize>,
}

impl WeakCellSpan {
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.length.get()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The start of the cell of the entry at `index`, or none if the cell is dead.
    ///
    /// # Safety
    ///
    /// `index` must be less than the length, and nothing may have changed the registry since C++ last mirrored it.
    #[inline(always)]
    pub unsafe fn cell_at(&self, index: usize) -> Option<NonNull<u8>> {
        debug_assert!(index < self.len());
        // SAFETY: Guaranteed by the caller: the entry is a live GC::Weak, which points at a GC::WeakImpl.
        unsafe {
            let weak_impl = *self.entries.get().add(index);
            libgc_api::WeakImpl::cell_of_raw(NonNull::new_unchecked(weak_impl.cast_mut().cast())).map(NonNull::cast)
        }
    }

    /// Calls `callback` with the start of the cell of each live entry, in the registry's order.
    ///
    /// # Safety
    ///
    /// Nothing may have changed the registry since C++ last mirrored it, and `callback` must not change it, so must not
    /// call into C++.
    #[inline(always)]
    pub unsafe fn for_each_cell(&self, mut callback: impl FnMut(NonNull<u8>)) {
        for index in 0..self.len() {
            // SAFETY: Guaranteed by the caller.
            if let Some(cell) = unsafe { self.cell_at(index) } {
                callback(cell);
            }
        }
    }
}

/// A field of a core that points at the WeakCellSpan of a DOM::WeakCellRegistry, which C++ sets as it allocates the
/// registry, which then lives as long as the document, or null while there is none. It holds no cell.
#[repr(transparent)]
pub struct WeakCellRegistryField(Cell<*const WeakCellSpan>);

impl WeakCellRegistryField {
    #[inline(always)]
    fn span(&self) -> Option<&WeakCellSpan> {
        // SAFETY: C++ points the field at the span of a registry it owns for as long as the field points at it.
        unsafe { self.0.get().as_ref() }
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.span().map_or(0, WeakCellSpan::len)
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `callback` with the start of the cell of each live entry, in the registry's order.
    ///
    /// # Safety
    ///
    /// As for WeakCellSpan::for_each_cell().
    #[inline(always)]
    pub unsafe fn for_each_cell(&self, callback: impl FnMut(NonNull<u8>)) {
        if let Some(span) = self.span() {
            // SAFETY: Guaranteed by the caller.
            unsafe { span.for_each_cell(callback) };
        }
    }
}

impl WeakCellRegistryField {
    /// The field of a document that has registered no cell of the set.
    #[inline(always)]
    pub(super) fn empty() -> Self {
        Self(Cell::new(core::ptr::null()))
    }
}

#[cfg(test)]
impl WeakCellRegistryField {
    /// Mirrors `entries`, which live for the rest of the process, as C++ does.
    pub(crate) fn set_for_test(&self, entries: &'static [*const c_void]) {
        let span = Box::leak(Box::new(WeakCellSpan {
            entries: Cell::new(entries.as_ptr()),
            length: Cell::new(entries.len()),
        }));
        self.0.set(span);
    }
}

/// An object that a WeakCoreList holds weakly.
struct WeakCoreEntry {
    /// The object's cell. The collector points it at the new address of a cell it moves, and nulls it as the cell dies.
    cell: WeakImpl,
    /// Where the object's core starts, in bytes from the start of its cell, which moves with the cell.
    core_offset: usize,
}

impl WeakCoreEntry {
    /// The start of the object's core, or none if the object is dead.
    #[inline(always)]
    fn core(&self) -> Option<NonNull<u8>> {
        // SAFETY: The core is in the cell, `core_offset` bytes into it.
        self.cell
            .cell()
            .map(|cell| unsafe { cell.cast::<u8>().byte_add(self.core_offset) })
    }
}

struct WeakCoreList {
    entries: Vec<WeakCoreEntry>,
    /// The length at which push() next drops the entries of the objects that died.
    /// OPTIMIZATION: Dropping them only once the list has doubled keeps adding an object amortized constant time.
    prune_length: usize,
}

impl WeakCoreList {
    fn push(&mut self, entry: WeakCoreEntry) {
        if self.entries.len() >= self.prune_length {
            self.entries.retain(|entry| entry.cell.cell().is_some());
            self.prune_length = (self.entries.len() * 2).max(8);
        }
        self.entries.push(entry);
    }
}

/// A field of a core that holds a WeakCoreList, which it allocates as the first object is added, or null while there is
/// none, so that a document without NodeIterators, which is most of them, spends a pointer on it and nothing more. The
/// list holds no object alive: an object in it dies as soon as nothing else keeps it alive, and the list then skips it.
#[repr(transparent)]
pub struct WeakCoreListField(Cell<*mut WeakCoreList>);

const _: () = assert!(size_of::<WeakCoreListField>() == 8);

impl WeakCoreListField {
    /// The field of a document that has added no object of the set.
    #[inline(always)]
    pub(super) const fn empty() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    #[inline(always)]
    fn list(&self) -> Option<&WeakCoreList> {
        // SAFETY: Only this module writes the list, never while it is borrowed.
        unsafe { self.0.get().as_ref() }
    }

    /// Whether the set has no object. A set whose objects all died may still say it has some.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.list().is_none_or(|list| list.entries.is_empty())
    }

    /// Adds the object whose cell starts at `cell`, and whose core starts at `core`, in that cell.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live cell, which `core` is in, the call must be made on the main thread, and
    /// nothing may be reading the set.
    pub(super) unsafe fn add(&self, cell: NonNull<c_void>, core: NonNull<u8>) {
        // SAFETY: Guaranteed by the caller.
        unsafe { self.list_mut() }.push(WeakCoreEntry {
            // SAFETY: Guaranteed by the caller.
            cell: unsafe { WeakImpl::for_cell(cell) },
            core_offset: core.as_ptr() as usize - cell.as_ptr() as usize,
        });
    }

    /// The list, which it allocates if need be.
    ///
    /// # Safety
    ///
    /// Nothing else may borrow the list until the reference is dropped.
    #[allow(clippy::mut_from_ref)]
    unsafe fn list_mut(&self) -> &mut WeakCoreList {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::new(WeakCoreList {
                entries: Vec::new(),
                prune_length: 8,
            })));
        }
        // SAFETY: The list is allocated, and nothing else borrows it, as guaranteed by the caller.
        unsafe { &mut *self.0.get() }
    }

    /// Calls `callback` with the core of each live object, in the order they were added, each of which must be a `T`,
    /// and drops the entries of the dead ones, so that the set is empty again once all of its objects died.
    ///
    /// # Safety
    ///
    /// The core of each object of the set must be a `T`, `callback` must not change or read the set, and nothing else
    /// may be reading it.
    #[inline(always)]
    pub(super) unsafe fn for_each_core<T>(&self, mut callback: impl FnMut(&T)) {
        if self.0.get().is_null() {
            return;
        }
        // SAFETY: The list is allocated, and nothing else borrows it, as guaranteed by the caller.
        let list = unsafe { &mut *self.0.get() };
        list.entries.retain(|entry| {
            let Some(core) = entry.core() else {
                return false;
            };
            // SAFETY: Guaranteed by the caller: the object is live, and its core a `T`.
            callback(unsafe { core.cast::<T>().as_ref() });
            true
        });
    }

    /// Moves the live objects whose cores `predicate` answers true for to `other`, and drops the dead ones.
    ///
    /// # Safety
    ///
    /// The core of each object of the set must be a `T`, `predicate` must not change either set, and nothing may be
    /// reading them.
    pub(super) unsafe fn move_to<T>(&self, other: &WeakCoreListField, mut predicate: impl FnMut(&T) -> bool) {
        if self.0.get().is_null() || core::ptr::eq(self, other) {
            return;
        }
        // SAFETY: The list is allocated, and nothing else borrows it, as guaranteed by the caller.
        let list = unsafe { &mut *self.0.get() };
        list.entries.retain_mut(|entry| {
            let Some(core) = entry.core() else {
                return false;
            };
            // SAFETY: Guaranteed by the caller: the object is live, and its core a `T`.
            if !predicate(unsafe { core.cast::<T>().as_ref() }) {
                return true;
            }
            // SAFETY: The other list is another one, which nothing else borrows, as guaranteed by the caller.
            unsafe { other.list_mut() }.push(WeakCoreEntry {
                cell: entry.cell.clone(),
                core_offset: entry.core_offset,
            });
            false
        });
    }

    /// Frees the list, if any, as LibGC destroys the document whose field this is.
    pub(super) fn release(&self) {
        let list = self.0.replace(core::ptr::null_mut());
        if !list.is_null() {
            // SAFETY: The list was allocated as a Box, and nothing else holds it. Dropping it releases its weak
            //         references.
            drop(unsafe { Box::from_raw(list) });
        }
    }
}

// NB: WeakCellRegistry.h asserts the same layout of the struct it includes.
const _: () = assert!(size_of::<WeakCellSpan>() == 16 && align_of::<WeakCellSpan>() == 8);
const _: () = assert!(core::mem::offset_of!(WeakCellSpan, entries) == 0);
const _: () = assert!(core::mem::offset_of!(WeakCellSpan, length) == 8);
const _: () = assert!(size_of::<WeakCellRegistryField>() == 8);
