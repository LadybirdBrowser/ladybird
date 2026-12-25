/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JIT entry table: where calls into the JIT code of an executable go, and who owns that code, outside the GC heap.
//!
//! Every executable the VM registers while the JIT is on gets a slot for its life. The slot holds the entry that
//! calls of the executable's functions jump to (its JIT code, or else an entry that has the interpreter run the
//! frame), the executable it belongs to, and the executable's JIT code. Executables keep only their slot number, which
//! JIT code and the runtime mask into the table and check against the slot's owner. Nothing in the GC heap points at
//! JIT code, so a corrupted executable can at worst name the slot of another executable, which the owner check
//! catches. On Windows, which commits slots as they get used, it can also name a slot past the ones in use, which
//! faults.

use core::cell::{Cell, RefCell};
#[cfg(all(feature = "address-sanitizer", not(windows)))]
use core::ffi::c_void;
use core::ptr::NonNull;

use super::code::{DetachedJitCode, JitCode, JitEntry};
use crate::gc::defer_gc::DeferGc;
use crate::gc::sweep::Sweep;
use crate::layout::cell::{CellHeader, Gc};

#[cfg(all(feature = "address-sanitizer", not(windows)))]
unsafe extern "C" {
    fn __lsan_register_root_region(start: *const c_void, size: usize);
    fn __lsan_unregister_root_region(start: *const c_void, size: usize);
}

/// How many slots the table has, a power of two. Executables registered while it is full never get JIT code.
pub const JIT_ENTRY_TABLE_CAPACITY: usize = 1 << 20;

/// Slot numbers are masked with this, which keeps them inside the table.
pub const JIT_ENTRY_SLOT_MASK: u32 = (JIT_ENTRY_TABLE_CAPACITY - 1) as u32;

/// Where the owners start, as a byte offset from the entries.
pub const JIT_ENTRY_TABLE_OWNERS_OFFSET: usize = JIT_ENTRY_TABLE_CAPACITY * 8;

/// Where the code starts, as a byte offset from the entries.
const JIT_ENTRY_TABLE_CODE_OFFSET: usize = 2 * JIT_ENTRY_TABLE_CAPACITY * 8;

const JIT_ENTRY_TABLE_SIZE: usize = 3 * JIT_ENTRY_TABLE_CAPACITY * 8;

/// The slot of executables without one. Its entry has the interpreter run the frame, and it has no owner.
pub const NO_JIT_ENTRY_SLOT: u32 = 0;

/// Windows has no mappings that take no commit charge until they are written to, and every worker would pay for the
/// whole table. The arrays get committed together, this many slots at a time.
#[cfg(windows)]
const SLOTS_COMMITTED_AT_ONCE: u32 = (64 * 1024 / 8) as u32;

/// One reserved mapping of three parallel arrays, indexed by slot: the entries (`Option<JitEntry>`), the owners (the
/// address of the owning executable's head, as `u64`) and the code (`Option<Box<JitCode>>`). Its address stays the
/// same for the VM's life, so JIT code embeds it.
pub struct JitEntryTable {
    base: NonNull<u8>,
    /// What freed slots and new executables' slots get as their entry.
    not_compiled_entry: JitEntry,
    /// The first slot no executable ever had.
    next_slot: Cell<u32>,
    free_slots: RefCell<Vec<u32>>,
}

impl JitEntryTable {
    pub fn new(not_compiled_entry: JitEntry) -> Self {
        #[cfg(not(windows))]
        // SAFETY: A fresh anonymous mapping, which no one else uses. Its pages read as zeroes until written: no owner
        //         and no code in every slot.
        let base = unsafe {
            let base = libc::mmap(
                core::ptr::null_mut(),
                JIT_ENTRY_TABLE_SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            );
            assert!(base != libc::MAP_FAILED, "mapping the JIT entry table failed");
            base.cast::<u8>()
        };
        // NB: Pages read as zeroes once committed: no owner and no code in every slot.
        #[cfg(windows)]
        let base = ak::windows_code_memory::reserve(JIT_ENTRY_TABLE_SIZE);
        let table = Self {
            base: NonNull::new(base).expect("mapping the JIT entry table failed"),
            not_compiled_entry,
            next_slot: Cell::new(NO_JIT_ENTRY_SLOT + 1),
            free_slots: RefCell::default(),
        };
        #[cfg(windows)]
        assert!(
            table.commit_slots_from(NO_JIT_ENTRY_SLOT),
            "committing the JIT entry table failed"
        );
        table.entry_cell(NO_JIT_ENTRY_SLOT).set(Some(not_compiled_entry));
        // NB: The leak checker does not look into mappings for pointers, and would report the JIT code of a VM that
        //     lives until the process exits (js) as leaked.
        #[cfg(all(feature = "address-sanitizer", not(windows)))]
        // SAFETY: The code of the table is inside its mapping, which lives as long as the table.
        unsafe {
            __lsan_register_root_region(table.code_start(), JIT_ENTRY_TABLE_SIZE - JIT_ENTRY_TABLE_CODE_OFFSET);
        }
        table
    }

    /// Commits the next `SLOTS_COMMITTED_AT_ONCE` slots from `slot`, a multiple of that, in all three arrays. Returns
    /// whether that worked, which only fails when the system is out of commit.
    #[cfg(windows)]
    fn commit_slots_from(&self, slot: u32) -> bool {
        [0, JIT_ENTRY_TABLE_OWNERS_OFFSET, JIT_ENTRY_TABLE_CODE_OFFSET]
            .into_iter()
            .all(|array_offset| {
                let offset = array_offset + 8 * slot as usize;
                // SAFETY: Slots are inside the table, and the capacity is a multiple of how many get committed at
                //         once. Committing pages again keeps what they hold.
                unsafe {
                    ak::windows_code_memory::make_writable(
                        self.base.as_ptr().add(offset),
                        8 * SLOTS_COMMITTED_AT_ONCE as usize,
                    )
                }
            })
    }

    #[cfg(all(feature = "address-sanitizer", not(windows)))]
    fn code_start(&self) -> *const c_void {
        // NB: The offset is inside the mapping.
        self.base.as_ptr().wrapping_add(JIT_ENTRY_TABLE_CODE_OFFSET).cast()
    }

    /// The address of the entries, which JIT code embeds.
    pub fn address(&self) -> u64 {
        self.base.as_ptr() as u64
    }

    /// The address of the slot's entry.
    pub fn entry_address(&self, slot: u32) -> u64 {
        self.address() + 8 * u64::from(slot & JIT_ENTRY_SLOT_MASK)
    }

    fn entry_cell(&self, slot: u32) -> &Cell<Option<JitEntry>> {
        // SAFETY: The masked slot is inside the entries, which live as long as the table.
        unsafe { &*self.base.as_ptr().add(8 * (slot & JIT_ENTRY_SLOT_MASK) as usize).cast() }
    }

    fn owner_cell(&self, slot: u32) -> &Cell<u64> {
        // SAFETY: The masked slot is inside the owners, which live as long as the table.
        unsafe {
            &*self
                .base
                .as_ptr()
                .add(JIT_ENTRY_TABLE_OWNERS_OFFSET + 8 * (slot & JIT_ENTRY_SLOT_MASK) as usize)
                .cast()
        }
    }

    fn code_cell(&self, slot: u32) -> &Cell<Option<Box<JitCode>>> {
        // SAFETY: The masked slot is inside the code array, which lives as long as the table.
        unsafe {
            &*self
                .base
                .as_ptr()
                .add(JIT_ENTRY_TABLE_CODE_OFFSET + 8 * (slot & JIT_ENTRY_SLOT_MASK) as usize)
                .cast()
        }
    }

    /// A slot for the executable whose head is at `owner`, with the not compiled entry, or `NO_JIT_ENTRY_SLOT` if the
    /// table is full (on Windows, also if the system is out of commit for more slots).
    pub fn allocate(&self, owner: u64) -> u32 {
        let slot = match self.free_slots.borrow_mut().pop() {
            Some(slot) => slot,
            None => {
                let slot = self.next_slot.get();
                if slot as usize == JIT_ENTRY_TABLE_CAPACITY {
                    return NO_JIT_ENTRY_SLOT;
                }
                // NB: The next allocation tries again.
                #[cfg(windows)]
                if slot.is_multiple_of(SLOTS_COMMITTED_AT_ONCE) && !self.commit_slots_from(slot) {
                    return NO_JIT_ENTRY_SLOT;
                }
                self.next_slot.set(slot + 1);
                slot
            }
        };
        self.entry_cell(slot).set(Some(self.not_compiled_entry));
        self.owner_cell(slot).set(owner);
        slot
    }

    /// Frees the slot of the executable whose head is at `owner`, which died, and returns its code.
    pub fn free(&self, slot: u32, owner: u64, _: &Sweep<'_>) -> Option<JitCode> {
        let slot = slot & JIT_ENTRY_SLOT_MASK;
        if slot == NO_JIT_ENTRY_SLOT {
            return None;
        }
        assert!(
            self.is_owned_by(slot, owner),
            "only the owner of a JIT entry slot frees it"
        );
        self.entry_cell(slot).set(Some(self.not_compiled_entry));
        self.owner_cell(slot).set(0);
        self.free_slots.borrow_mut().push(slot);
        self.code_cell(slot).take().map(|code| *code)
    }

    /// Has a collection that moves the executable that owns the slot, which survived it, point the slot at the copy.
    pub fn record_owner_slot(&self, slot: u32, sweep: &Sweep<'_>) {
        let owner = self.owner_cell(slot);
        assert_ne!(owner.get(), 0, "a slot that an executable owns has an owner");
        // SAFETY: The owner is the address of the head of a live executable, which is at the start of its cell, so the
        //         word is laid out as a Gc to it. Only allocate() and free() write it, which nothing calls until the
        //         collection is over, and the table lives as long as the VM.
        unsafe { sweep.record_slot(&*owner.as_ptr().cast::<Gc<CellHeader>>()) };
    }

    /// Whether the slot belongs to the executable whose head is at `owner`.
    pub fn is_owned_by(&self, slot: u32, owner: u64) -> bool {
        owner != 0 && self.owner_cell(slot).get() == owner
    }

    /// Where calls through the slot, which an executable has or had, enter.
    pub fn entry(&self, slot: u32) -> JitEntry {
        self.entry_cell(slot)
            .get()
            .expect("a slot that was allocated has an entry")
    }

    /// Makes calls through the slot enter `entry`, or else have the interpreter run the frame.
    pub fn set_entry(&self, slot: u32, entry: Option<JitEntry>) {
        self.entry_cell(slot)
            .set(Some(entry.unwrap_or(self.not_compiled_entry)));
    }

    /// The code attached to the slot.
    pub fn code(&self, slot: u32) -> Option<&JitCode> {
        // SAFETY: The code stays in the slot until detach_code() or free() takes it, which callers do not do while
        //         they use the reference.
        unsafe { (*self.code_cell(slot).as_ptr()).as_deref() }
    }

    /// Attaches `code` to the slot, which has none, and has the next minor collection visit its executable, which holds
    /// the cells of the code.
    pub fn attach_code(&self, slot: u32, code: JitCode, _: &DeferGc<'_>) {
        assert_ne!(slot & JIT_ENTRY_SLOT_MASK, NO_JIT_ENTRY_SLOT);
        // NB: The first executable is the one the code is attached to.
        let executable = code.snapshot_executable(0).executable;
        assert!(self.code_cell(slot).replace(Some(Box::new(code))).is_none());
        executable.record_jit_code_change();
    }

    /// Drops the code attached to the slot, or moves it to `parking`, whose owner drops it later.
    pub fn detach_code(&self, slot: u32, parking: Option<&RefCell<DetachedJitCode>>) {
        assert_ne!(slot & JIT_ENTRY_SLOT_MASK, NO_JIT_ENTRY_SLOT);
        match parking {
            Some(parking) => parking.borrow_mut().extend(self.code_cell(slot).take()),
            None => drop(self.code_cell(slot).take()),
        }
    }
}

impl Drop for JitEntryTable {
    fn drop(&mut self) {
        for slot in 0..self.next_slot.get() {
            drop(self.code_cell(slot).take());
        }
        #[cfg(all(feature = "address-sanitizer", not(windows)))]
        // SAFETY: The region registered when the table was made.
        unsafe {
            __lsan_unregister_root_region(self.code_start(), JIT_ENTRY_TABLE_SIZE - JIT_ENTRY_TABLE_CODE_OFFSET);
        }
        // SAFETY: The table's mapping, which nothing uses anymore.
        #[cfg(not(windows))]
        unsafe {
            libc::munmap(self.base.as_ptr().cast(), JIT_ENTRY_TABLE_SIZE);
        }
        // SAFETY: As above.
        #[cfg(windows)]
        unsafe {
            ak::windows_code_memory::release(self.base.as_ptr());
        }
    }
}
