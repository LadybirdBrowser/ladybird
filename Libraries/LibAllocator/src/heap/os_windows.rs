/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Windows charges every committed page against the system commit limit
//! when it is committed rather than when it is touched. The heap therefore
//! reserves its address space inaccessible, and commits each part of it as
//! the part is handed out. Reserved pages that are never committed serve as
//! guard pages.

use core::ffi::c_void;
use core::ptr::null_mut;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_RESET: u32 = 0x80000;
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READWRITE: u32 = 0x04;

#[repr(C)]
struct SystemInfo {
    processor_architecture: u16,
    reserved: u16,
    page_size: u32,
    minimum_application_address: *mut c_void,
    maximum_application_address: *mut c_void,
    active_processor_mask: usize,
    number_of_processors: u32,
    processor_type: u32,
    allocation_granularity: u32,
    processor_level: u16,
    processor_revision: u16,
}

#[repr(C)]
struct MemoryBasicInformation {
    base_address: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(address: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn VirtualFree(address: *mut c_void, size: usize, kind: u32) -> i32;
    fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    fn VirtualQuery(address: *const c_void, buffer: *mut MemoryBasicInformation, length: usize) -> usize;
    fn VirtualUnlock(address: *mut c_void, size: usize) -> i32;
    fn GetSystemInfo(info: *mut SystemInfo);
    fn GetTickCount64() -> u64;
}

// The system's preferred random number generator, which cannot fail. Rust's
// standard library uses it too. Bind it lazily, as there is no import library.
#[link(name = "bcryptprimitives", kind = "raw-dylib")]
unsafe extern "system" {
    fn ProcessPrng(buffer: *mut u8, length: usize) -> i32;
}

pub(super) fn page_size() -> usize {
    let mut info = core::mem::MaybeUninit::<SystemInfo>::uninit();
    // SAFETY: GetSystemInfo fills the whole structure and cannot fail.
    unsafe {
        GetSystemInfo(info.as_mut_ptr());
        info.assume_init().page_size as usize
    }
}

pub(super) fn random(bytes: &mut [u8; 256]) {
    // SAFETY: The buffer is writable. ProcessPrng always fills it.
    unsafe {
        ProcessPrng(bytes.as_mut_ptr(), bytes.len());
    }
}

#[link(name = "api-ms-win-core-synch-l1-2-0", kind = "raw-dylib")]
unsafe extern "system" {
    fn WaitOnAddress(address: *const c_void, compare: *const c_void, size: usize, milliseconds: u32) -> i32;
    fn WakeByAddressSingle(address: *const c_void);
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn RtlDllShutdownInProgress() -> u8;
}

// ExitProcess() ends all other threads, wherever they are, before the
// destructors of DLLs run. A lock that one of them held stays locked, and
// the state behind it can be half updated.
pub(super) fn is_exiting() -> bool {
    // SAFETY: The function only reads the state of the loader.
    unsafe { RtlDllShutdownInProgress() != 0 }
}

// Wait while the value is as expected, or until woken. May return early.
pub(super) fn wait(value: &core::sync::atomic::AtomicU32, expected: u32) {
    // SAFETY: Both addresses are valid for 4 bytes. WaitOnAddress does not
    // allocate in this process.
    unsafe {
        WaitOnAddress(value.as_ptr().cast(), (&raw const expected).cast(), 4, u32::MAX);
    }
}

pub(super) fn wake_one(value: &core::sync::atomic::AtomicU32) {
    // SAFETY: The address is valid.
    unsafe { WakeByAddressSingle(value.as_ptr().cast()) }
}

/// Reserve inaccessible address space. Parts become usable through commit.
pub(super) fn reserve(length: usize) -> *mut u8 {
    // SAFETY: A new reservation at an address of the system's choice.
    unsafe { VirtualAlloc(null_mut(), length, MEM_RESERVE, PAGE_NOACCESS).cast() }
}

/// Make the pages overlapping an interval of a reservation readable and
/// writable. Committed pages start zeroed, and committing a page again
/// leaves its contents unchanged. Fails at the system commit limit.
// SAFETY: The caller owns every page overlapping the interval, and none of
// them is a guard page.
pub(super) unsafe fn commit(base: *mut u8, length: usize) -> bool {
    if length == 0 {
        return true;
    }
    let page = page_size();
    let start = base.addr() & !(page - 1);
    let end = (base.addr() + length).next_multiple_of(page);
    let base = base.with_addr(start);
    // SAFETY: The interval lies inside a reservation the caller owns.
    unsafe { !VirtualAlloc(base.cast(), end - start, MEM_COMMIT, PAGE_READWRITE).is_null() }
}

// Discarded pages still count against the commit limit, so the heap also
// gives up the commitment for whole slabs and longer stretches.
pub(super) const DECOMMITS: bool = true;

/// Give up pages and the commitment for them. They must be committed again
/// before use. Pages that are not committed are fine.
// SAFETY: The caller owns the page-aligned interval, and nothing uses it.
pub(super) unsafe fn decommit(base: *mut u8, length: usize) -> usize {
    // NB: A length of zero would mean the whole reservation.
    if length == 0 {
        return 0;
    }
    // SAFETY: The caller keeps the contract.
    if unsafe { VirtualFree(base.cast(), length, MEM_DECOMMIT) } != 0 {
        length
    } else {
        0
    }
}

/// Reserve and commit a fresh, zeroed, readable and writable mapping.
#[cfg(test)]
pub(super) fn map(length: usize) -> *mut u8 {
    // SAFETY: A new mapping at an address of the system's choice.
    unsafe { VirtualAlloc(null_mut(), length, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() }
}

pub(super) fn can_reserve(length: usize) -> bool {
    let base = reserve(length);
    if base.is_null() {
        return false;
    }
    // SAFETY: Release the entire unused probe.
    unsafe { unmap(base, length) };
    true
}

// How much more of a region the heap commits at a time as it hands out
// its address space.
pub(super) const DUMP_GRANULE: usize = 1 << 20;

// The first step of each region, which then grow with what the
// region has committed, up to the size above. Most processes use little of most domains, and untouched memory
// still counts against the commit limit.
pub(super) const FIRST_GRANULE: usize = 64 * 1024;

/// How much to commit next in a region that has committed `so_far` bytes: at
/// most a quarter more, as a power of two.
pub(super) const fn step(so_far: usize, granule: usize) -> usize {
    let mut step = FIRST_GRANULE;
    while step < granule && 8 * step <= so_far {
        step *= 2;
    }
    step
}

// Windows writes minidumps of the memory a crash reporter asks for, not of
// every mapping, so there is nothing to exclude.
pub(super) const unsafe fn set_dumpable(_base: *mut u8, _length: usize, _dumpable: bool) {}

// SAFETY: The caller owns an unused, page-aligned interval.
pub(super) unsafe fn guard(base: *mut u8, page: usize) -> bool {
    let mut info = core::mem::MaybeUninit::<MemoryBasicInformation>::uninit();
    // SAFETY: The caller owns the page, and info is writable.
    unsafe {
        if VirtualQuery(base.cast(), info.as_mut_ptr(), size_of::<MemoryBasicInformation>()) == 0 {
            return false;
        }
        // A reserved page is already inaccessible, and the heap never commits a guard page.
        if info.assume_init().state == MEM_RESERVE {
            return true;
        }
        let mut old = 0;
        VirtualProtect(base.cast(), page, PAGE_NOACCESS, &raw mut old) != 0
    }
}

// SAFETY: base is the start of an owned mapping, which is released whole.
pub(super) unsafe fn unmap(base: *mut u8, _length: usize) {
    unsafe {
        VirtualFree(base.cast(), 0, MEM_RELEASE);
    }
}

// SAFETY: The whole aligned page interval is committed and belongs to the
// caller. There are no outstanding allocations or allocator metadata in it.
pub(super) unsafe fn discard(base: *mut u8, length: usize) -> usize {
    if length == 0 {
        return 0;
    }
    // Like MADV_FREE, MEM_RESET keeps the pages committed but lets the system
    // drop their contents rather than write them to the paging file, so the
    // heap can reuse them without committing them again. The pages stay in
    // the working set until it is trimmed, and unlocking pages that are not
    // locked takes them out of it right away. DiscardVirtualMemory() would do
    // both, but its cost grows with the size of the working set, to several
    // milliseconds per call in a browser process.
    unsafe {
        if VirtualAlloc(base.cast(), length, MEM_RESET, PAGE_READWRITE).is_null() {
            return 0;
        }
        VirtualUnlock(base.cast(), length);
    }
    length
}

pub(super) fn milliseconds() -> usize {
    // SAFETY: GetTickCount64 has no arguments.
    unsafe { GetTickCount64() as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_does_not_change_adjacent_pages() {
        let page = page_size();
        assert_eq!(page, 4096);
        let base = map(4 * page);
        assert!(!base.is_null());
        // SAFETY: The first three pages are private, writable and
        // exclusively owned. The guard lies in the unused fourth page.
        unsafe {
            assert!(guard(base.add(3 * page), page));
            base.write_bytes(0x5a, 3 * page);
            assert_eq!(discard(base.add(page), page), page);
            assert_eq!(base.add(page - 1).read_volatile(), 0x5a);
            assert_eq!(base.add(2 * page).read_volatile(), 0x5a);
            unmap(base, 4 * page);
        }
    }

    #[test]
    fn reserved_pages_become_usable_when_committed() {
        let page = page_size();
        let base = reserve(64 * page);
        assert!(!base.is_null());
        // SAFETY: The reservation is exclusively owned. The last page
        // stays reserved as a guard.
        unsafe {
            assert!(guard(base.add(63 * page), page));
            assert!(commit(base.add(page + 1), 2 * page));
            // The interval rounds outward to whole pages.
            assert_eq!(base.add(page).read_volatile(), 0);
            base.add(3 * page - 1).write_volatile(0x5a);
            assert!(commit(base.add(2 * page), page));
            assert_eq!(base.add(3 * page - 1).read_volatile(), 0x5a);
            unmap(base, 64 * page);
        }
    }

    #[test]
    fn refill_uses_the_system_entropy_source() {
        let before = milliseconds();
        let mut bytes = [0; 256];
        random(&mut bytes);
        assert!(bytes.iter().any(|&b| b != 0));
        assert!(milliseconds() >= before);
    }
}
