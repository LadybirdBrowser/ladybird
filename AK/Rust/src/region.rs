/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Ranges of address space of a process's own, with memory that comes straight from the system and goes back to it.

use core::ffi::CStr;
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

/// What the system does for a region. Addresses and sizes are multiples of the page size.
#[cfg(all(unix, not(miri)))]
pub(crate) mod system {
    use core::ffi::CStr;
    use core::ptr::NonNull;

    pub fn page_size() -> usize {
        // SAFETY: sysconf() has no preconditions.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        usize::try_from(size).expect("the page size is positive")
    }

    /// Maps `size` bytes that nothing can access, at `address` in place of what is mapped there, or anywhere if it is
    /// null. Returns `None` if the system refuses the mapping.
    ///
    /// # Safety
    ///
    /// Unless `address` is null, the range must be inside a reservation that nothing reads or writes.
    unsafe fn map_inaccessible(address: *mut libc::c_void, size: usize, name: &CStr) -> Option<NonNull<u8>> {
        let fixed = if address.is_null() { 0 } else { libc::MAP_FIXED };
        // SAFETY: A new mapping at an address of the system's choosing has no preconditions, and the caller keeps the
        //         contract for a mapping in place of another.
        let mapping = unsafe {
            libc::mmap(
                address,
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE | fixed,
                -1,
                0,
            )
        };
        if mapping == libc::MAP_FAILED {
            return None;
        }
        // NB: The name tells the memory of regions apart in /proc/<pid>/smaps. A kernel that cannot name mappings
        //     fails the call, which changes nothing.
        #[cfg(target_os = "linux")]
        // SAFETY: The range is the mapping made above, and the kernel copies the name.
        unsafe {
            libc::prctl(
                libc::PR_SET_VMA,
                libc::PR_SET_VMA_ANON_NAME as libc::c_ulong,
                mapping.addr() as libc::c_ulong,
                size as libc::c_ulong,
                name.as_ptr(),
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = name;
        Some(NonNull::new(mapping.cast()).expect("no mapping is at address zero"))
    }

    /// Reserves `size` bytes of address space, which is no memory yet, or returns `None` if the system has none left.
    pub fn try_reserve(size: usize, name: &CStr) -> Option<NonNull<u8>> {
        // SAFETY: The address is null.
        unsafe { map_inaccessible(core::ptr::null_mut(), size, name) }
    }

    /// Makes a range memory that can be read and written. The memory holds zeros.
    ///
    /// # Safety
    ///
    /// The range must be inside a reservation from `try_reserve()`, and not be memory already.
    pub unsafe fn commit(address: NonNull<u8>, size: usize) {
        // SAFETY: The caller keeps the contract.
        let committed = unsafe { try_commit(address, size) };
        assert!(committed, "the system has no memory for a region");
    }

    /// Makes a range memory that can be read and written, as `commit()` does, or returns false if the system has
    /// no memory for it.
    ///
    /// # Safety
    ///
    /// The range must be inside a reservation from `try_reserve()`, and not be memory already.
    pub unsafe fn try_commit(address: NonNull<u8>, size: usize) -> bool {
        // SAFETY: The caller keeps the contract.
        unsafe { libc::mprotect(address.as_ptr().cast(), size, libc::PROT_READ | libc::PROT_WRITE) == 0 }
    }

    /// Gives the memory of a range back to the system. The range stays reserved.
    ///
    /// # Safety
    ///
    /// The range must be inside a reservation from `try_reserve()`, and nothing may read or write it until it is
    /// committed again.
    pub unsafe fn decommit(address: NonNull<u8>, size: usize, name: &CStr) {
        // NB: A new mapping in place of the pages drops them at once on every Unix. Advice to the kernel either leaves
        //     the pages for it to take later, or is not the same call everywhere.
        // SAFETY: The caller keeps the contract.
        unsafe { map_inaccessible(address.as_ptr().cast(), size, name) }
            .expect("giving the memory of a region back failed");
    }

    /// Gives the address space of a reservation back.
    ///
    /// # Safety
    ///
    /// `base` and `size` must be those of a reservation from `try_reserve()` that nothing uses anymore.
    pub unsafe fn release(base: NonNull<u8>, size: usize) {
        // SAFETY: The caller keeps the contract.
        let result = unsafe { libc::munmap(base.as_ptr().cast(), size) };
        assert_eq!(result, 0, "unmapping the address space of a region failed");
    }
}

/// What the system does for a region. Addresses and sizes are multiples of the page size.
#[cfg(all(windows, not(miri)))]
pub(crate) mod system {
    use core::ffi::{CStr, c_void};
    use core::ptr::NonNull;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_DECOMMIT: u32 = 0x4000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_GUARD: u32 = 0x100;

    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut c_void,
        _allocation_base: *mut c_void,
        _allocation_protect: u32,
        _partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        _kind: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn VirtualAlloc(address: *mut c_void, size: usize, allocation_type: u32, protect: u32) -> *mut c_void;
        fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
        fn VirtualQuery(address: *const c_void, information: *mut MemoryBasicInformation, length: usize) -> usize;
    }

    pub fn page_size() -> usize {
        4096
    }

    pub fn try_reserve(size: usize, _name: &CStr) -> Option<NonNull<u8>> {
        // SAFETY: A reservation at an address of the system's choosing has no preconditions.
        let base = unsafe { VirtualAlloc(core::ptr::null_mut(), size, MEM_RESERVE, PAGE_NOACCESS) };
        NonNull::new(base.cast())
    }

    /// Makes a range memory that can be read and written. The memory holds zeros.
    ///
    /// # Safety
    ///
    /// The range must be inside a reservation from `try_reserve()`, and not be memory already.
    pub unsafe fn commit(address: NonNull<u8>, size: usize) {
        // SAFETY: The caller keeps the contract.
        let committed = unsafe { try_commit(address, size) };
        assert!(committed, "the system has no memory for a region");
    }

    pub unsafe fn try_commit(address: NonNull<u8>, size: usize) -> bool {
        unsafe { !VirtualAlloc(address.as_ptr().cast(), size, MEM_COMMIT, PAGE_READWRITE).is_null() }
    }

    pub unsafe fn try_commit_guard(address: NonNull<u8>, size: usize) -> bool {
        unsafe { !VirtualAlloc(address.as_ptr().cast(), size, MEM_COMMIT, PAGE_READWRITE | PAGE_GUARD).is_null() }
    }

    pub unsafe fn start_of_memory_up_to(low: NonNull<u8>, high: usize) -> usize {
        let mut address = low.addr().get();
        while address < high {
            let mut information = core::mem::MaybeUninit::<MemoryBasicInformation>::uninit();
            let information = unsafe {
                let written = VirtualQuery(
                    core::ptr::without_provenance(address),
                    information.as_mut_ptr(),
                    size_of::<MemoryBasicInformation>(),
                );
                assert_ne!(written, 0, "querying the memory of a region failed");
                information.assume_init()
            };
            let end = information.base_address.addr() + information.region_size;
            if end >= high && information.state == MEM_COMMIT && information.protect & PAGE_GUARD == 0 {
                return address;
            }
            address = end;
        }
        high
    }

    /// Gives the memory of a range back to the system. The range stays reserved.
    ///
    /// # Safety
    ///
    /// The range must be inside a reservation from `try_reserve()`, and nothing may read or write it until `commit()`.
    pub unsafe fn decommit(address: NonNull<u8>, size: usize, _name: &CStr) {
        // SAFETY: The caller keeps the contract.
        let result = unsafe { VirtualFree(address.as_ptr().cast(), size, MEM_DECOMMIT) };
        assert_ne!(result, 0, "giving the memory of a region back failed");
    }

    /// Gives the address space of a reservation back.
    ///
    /// # Safety
    ///
    /// `base` must come from `try_reserve()`, and nothing may use the reservation anymore.
    pub unsafe fn release(base: NonNull<u8>, _size: usize) {
        // SAFETY: The caller keeps the contract.
        let result = unsafe { VirtualFree(base.as_ptr().cast(), 0, MEM_RELEASE) };
        assert_ne!(result, 0, "releasing the address space of a region failed");
    }
}

/// Miri has no way to change what a page allows, so one allocation that holds zeros stands in for a region there.
#[cfg(miri)]
mod system {
    use core::ffi::CStr;
    use core::ptr::NonNull;
    use std::alloc::{Layout, alloc_zeroed, dealloc, handle_alloc_error};

    pub fn page_size() -> usize {
        4096
    }

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, page_size()).expect("the size of a region is a multiple of its alignment")
    }

    pub fn try_reserve(size: usize, _name: &CStr) -> Option<NonNull<u8>> {
        // SAFETY: A region is at least a page, so the layout has a size.
        let base = unsafe { alloc_zeroed(layout(size)) };
        Some(NonNull::new(base).unwrap_or_else(|| handle_alloc_error(layout(size))))
    }

    pub unsafe fn commit(_address: NonNull<u8>, _size: usize) {}

    pub unsafe fn decommit(_address: NonNull<u8>, _size: usize, _name: &CStr) {}

    pub unsafe fn release(base: NonNull<u8>, size: usize) {
        // SAFETY: The caller passes what `try_reserve()` allocated with this layout.
        unsafe { dealloc(base.as_ptr(), layout(size)) };
    }
}

/// How many bytes of address space the process has, whether they are in use or not: what the kernel gives a process, or
/// the limit set on it, if that is less. This is `usize::MAX` where nothing says that it is small.
pub fn address_space_size() -> usize {
    #[cfg(all(target_os = "linux", not(miri)))]
    {
        let mut limit = libc::rlimit {
            rlim_cur: libc::RLIM_INFINITY,
            rlim_max: libc::RLIM_INFINITY,
        };
        // SAFETY: getrlimit() writes to a local, and getauxval() has no preconditions.
        let random_bytes = unsafe {
            libc::getrlimit(libc::RLIMIT_AS, &raw mut limit);
            usize::try_from(libc::getauxval(libc::AT_RANDOM)).expect("an address fits in a usize")
        };
        // NB: The kernel puts these bytes above the stack of the main thread, at the very top of the address space, so
        //     the address needs as many bits as the address space has.
        let size = if random_bytes == 0 {
            usize::MAX
        } else {
            random_bytes.checked_next_power_of_two().unwrap_or(usize::MAX)
        };
        // NB: No limit is the largest number there is.
        size.min(usize::try_from(limit.rlim_cur).unwrap_or(usize::MAX))
    }
    #[cfg(not(all(target_os = "linux", not(miri))))]
    usize::MAX
}

/// What a region is for, which decides how much of a small address space it takes. All regions of a kind share one part
/// of the address space, and each new one takes a small part of what the others left. So however many there are, they
/// leave most of the address space for everything else.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Work data of a thread, which has a few such regions for as long as it compiles or parses. With 39-bit addresses,
    /// the first ones get 1 GiB each.
    ThreadWork,
    /// Data of a job. A process can have thousands of jobs, waiting for a thread or done. With 39-bit addresses, the
    /// first regions get 16 MiB each.
    Job,
}

impl Kind {
    /// The address space that the regions of this kind have now.
    fn reserved(self) -> &'static AtomicUsize {
        static THREAD_WORK: AtomicUsize = AtomicUsize::new(0);
        static JOB: AtomicUsize = AtomicUsize::new(0);
        match self {
            Self::ThreadWork => &THREAD_WORK,
            Self::Job => &JOB,
        }
    }

    /// The most address space that a new region reserves, unless it needs more at once, when the process has
    /// `address_space_size` bytes, `reserved` of them in regions of this kind. With addresses of 47 or 48 bits, that is
    /// more than any region is made for.
    fn largest_reservation(self, address_space_size: usize, reserved: usize) -> usize {
        const MIB: usize = 1024 * 1024;
        let (budget, parts, minimum) = match self {
            Self::ThreadWork => (address_space_size / 16 * 3, 64, 64 * MIB),
            Self::Job => (address_space_size / 16, 2048, MIB),
        };
        1 << (budget.saturating_sub(reserved) / parts).max(minimum).ilog2()
    }
}

/// A range of address space of which the first `committed` bytes are memory that can be read and written. The rest is
/// reserved: nothing else gets mapped there, and it takes no memory. A region takes its address space when it first
/// gets memory, so one that is never used costs the system nothing.
pub(crate) struct Region {
    /// Where the address space of the region is, once it has some.
    base: Option<NonNull<u8>>,
    reserved: usize,
    committed: usize,
    kind: Kind,
    name: &'static CStr,
}

/// What a region without address space says it starts at: an address that is not null, with nothing there.
const NO_BASE: NonNull<u8> = NonNull::without_provenance(NonZeroUsize::new(4096).unwrap());

impl Region {
    /// Where the region starts, which is a multiple of 4096. A region with no memory may have nothing there.
    pub(crate) fn base(&self) -> NonNull<u8> {
        self.base.unwrap_or(NO_BASE)
    }

    /// How many bytes of address space the region has.
    pub(crate) fn reserved(&self) -> usize {
        self.reserved
    }

    pub(crate) fn name(&self) -> &'static CStr {
        self.name
    }

    /// Whether the region has taken its address space.
    #[cfg(test)]
    pub(crate) fn has_address_space(&self) -> bool {
        self.base.is_some()
    }

    /// How many bytes of the region are memory. They are its first ones.
    pub(crate) fn committed(&self) -> usize {
        self.committed
    }

    /// A region of at least `size` bytes, none of them memory yet.
    pub(crate) fn new(size: usize, kind: Kind, name: &'static CStr) -> Self {
        let reserved = size
            .max(1)
            .checked_next_multiple_of(system::page_size())
            .expect("a region fits in the address space");
        Self {
            base: None,
            reserved,
            committed: 0,
            kind,
            name,
        }
    }

    /// Makes at least the first `size` bytes memory. What was memory before keeps its contents.
    pub(crate) fn commit(&mut self, size: usize) {
        assert!(size <= self.reserved, "a region does not grow past what it reserved");
        let committed = size.next_multiple_of(system::page_size());
        if committed <= self.committed {
            return;
        }
        self.reserve(committed);
        let base = self.base.expect("a region has address space once it reserves it");
        // SAFETY: Both sizes are multiples of the page size and at most `reserved`, so the range is the part of the
        //         reservation from where its memory ends.
        unsafe { system::commit(base.add(self.committed), committed - self.committed) };
        self.committed = committed;
    }

    /// Reserves the address space of the region if it has none yet, with room for at least `size` bytes.
    pub(crate) fn reserve(&mut self, size: usize) {
        if self.base.is_none() {
            let needed = size.next_multiple_of(system::page_size());
            self.base = Some(self.take_address_space(needed));
        }
    }

    /// Reserves the address space of the region, or less if the address space is small (see `Kind`) or has no room for
    /// all of it, but at least `needed` bytes. The region can then give out no more than it got.
    fn take_address_space(&mut self, needed: usize) -> NonNull<u8> {
        let page_size = system::page_size();
        let reserved = self.kind.reserved();
        let largest = self
            .kind
            .largest_reservation(address_space_size(), reserved.load(Ordering::Relaxed));
        let mut size = self.reserved.min(largest.max(needed));
        loop {
            if let Some(base) = system::try_reserve(size, self.name) {
                self.reserved = size;
                reserved.fetch_add(size, Ordering::Relaxed);
                return base;
            }
            assert!(size > needed, "mapping address space for a region failed");
            size = (size / 2).next_multiple_of(page_size).max(needed);
        }
    }

    /// Gives the memory past the first `size` bytes back to the system.
    pub(crate) fn decommit_past(&mut self, size: usize) {
        if size >= self.committed {
            return;
        }
        let kept = size.next_multiple_of(system::page_size());
        if kept >= self.committed {
            return;
        }
        let base = self.base.expect("a region with memory has address space");
        // SAFETY: The range is the end of the memory of the reservation, and `committed` shrinks to leave it out, so
        //         nothing reads or writes it until commit() makes it memory again.
        unsafe { system::decommit(base.add(kept), self.committed - kept, self.name) };
        self.committed = kept;
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        let Some(base) = self.base else {
            return;
        };
        // SAFETY: The reservation is this region's, which nothing can use once it is dropped.
        unsafe { system::release(base, self.reserved) };
        self.kind.reserved().fetch_sub(self.reserved, Ordering::Relaxed);
    }
}

// SAFETY: A region owns its mapping, and no thread has a special tie to a mapping.
unsafe impl Send for Region {}

/// Memory of a fixed size that comes straight from the system. It holds zeros, and its pages take up no memory before
/// something is written to them.
pub struct ZeroedMemory {
    base: NonNull<u8>,
    size: usize,
}

impl ZeroedMemory {
    /// At least `size` bytes, aligned to a page.
    pub fn new(size: usize, name: &CStr) -> Self {
        let size = size
            .max(1)
            .checked_next_multiple_of(system::page_size())
            .expect("the memory fits in the address space");
        let base = system::try_reserve(size, name).expect("the system has no address space left");
        // SAFETY: The range is the whole reservation, which is not memory yet.
        unsafe { system::commit(base, size) };
        Self { base, size }
    }

    /// Where the memory starts. It is valid for reads and writes for as long as this lives.
    pub fn base(&self) -> NonNull<u8> {
        self.base
    }
}

impl Drop for ZeroedMemory {
    fn drop(&mut self) {
        // SAFETY: The reservation is this memory's, which nothing can use once it is dropped.
        unsafe { system::release(self.base, self.size) };
    }
}

// SAFETY: The memory owns its mapping, and no thread has a special tie to a mapping.
unsafe impl Send for ZeroedMemory {}

/// The size of a page of memory.
#[cfg(test)]
pub(crate) fn page_size() -> usize {
    system::page_size()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;
    const GIB: usize = 1 << 30;

    #[test]
    fn a_region_takes_a_small_part_of_a_small_address_space() {
        let first = |kind: Kind, address_space_size| kind.largest_reservation(address_space_size, 0);
        assert_eq!(first(Kind::ThreadWork, 512 * GIB), GIB);
        assert_eq!(first(Kind::ThreadWork, 256 * GIB), 512 * MIB);
        assert_eq!(first(Kind::ThreadWork, 1 << 47), 256 * GIB);
        assert_eq!(first(Kind::Job, 512 * GIB), 16 * MIB);
        assert_eq!(first(Kind::Job, 256 * GIB), 8 * MIB);
        assert_eq!(first(Kind::Job, 1 << 47), 4 * GIB);
        assert_eq!(first(Kind::Job, GIB), MIB);
    }

    #[test]
    fn zeroed_memory_can_be_read_and_written() {
        let size = 3 * page_size() + 1;
        let memory = ZeroedMemory::new(size, c"test");
        // SAFETY: The memory has at least `size` bytes, and nothing else refers to it.
        let bytes = unsafe { crate::slice_from_raw_parts_mut(memory.base().as_ptr(), size) };
        assert!(bytes.iter().all(|&byte| byte == 0));
        bytes[size - 1] = 1;
        assert_eq!(bytes[size - 1], 1);
    }

    #[test]
    fn many_regions_leave_most_of_a_small_address_space() {
        for (kind, count, most) in [(Kind::ThreadWork, 200, 96 * GIB), (Kind::Job, 10_000, 32 * GIB)] {
            let mut reserved = 0;
            for _ in 0..count {
                reserved += kind.largest_reservation(512 * GIB, reserved);
            }
            assert!(reserved <= most, "{reserved}");
        }
    }
}
