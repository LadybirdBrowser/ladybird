/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects a document keeps weakly, such as its live ranges and its NodeIterators, as a WeakCoreList: a weak
//! reference to the cell of each object, with where in the cell the core sits that the DOM algorithms read.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::WeakImpl;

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
/// none, so that a document without live ranges, which is most of them, spends a pointer on it and nothing more. The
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

    pub(super) fn has_live_object(&self) -> bool {
        self.list()
            .is_some_and(|list| list.entries.iter().any(|entry| entry.cell.cell().is_some()))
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
        let mut any_dead = false;
        for entry in &list.entries {
            let Some(core) = entry.core() else {
                any_dead = true;
                continue;
            };
            // SAFETY: Guaranteed by the caller: the object is live, and its core a `T`.
            callback(unsafe { core.cast::<T>().as_ref() });
        }
        if any_dead {
            list.entries.retain(|entry| entry.cell.cell().is_some());
        }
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
