/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ptr::null_mut;

// Callers often free memory between a failed call and the check of its error,
// so no system call of the heap may change errno.
fn preserving_errno<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "linux")]
    use libc::__errno_location as errno_location;
    #[cfg(not(target_os = "linux"))]
    use libc::__error as errno_location;
    // SAFETY: The location is valid for the lifetime of this thread.
    unsafe {
        let errno = *errno_location();
        let result = f();
        *errno_location() = errno;
        result
    }
}

pub(super) fn page_size() -> usize {
    // SAFETY: sysconf has no pointer arguments.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

// The system generator runs in user space, is seeded by the kernel, and
// reseeds after fork. getentropy would take a system call for every refill.
#[cfg(target_os = "macos")]
pub(super) fn random(bytes: &mut [u8; 256]) {
    // SAFETY: The buffer is writable for its whole length.
    unsafe { libc::arc4random_buf(bytes.as_mut_ptr().cast(), bytes.len()) };
}

// The C library runs the kernel's generator in user space where it can,
// which it does not do for getentropy.
#[cfg(target_os = "linux")]
pub(super) fn random(bytes: &mut [u8; 256]) {
    // SAFETY: The buffer is writable for its whole length. No signal
    // interrupts a request for up to 256 bytes. Abort without allocating
    // or unwinding if the OS cannot supply the randomness.
    unsafe {
        if libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) != bytes.len() as isize {
            libc::abort();
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn random(bytes: &mut [u8; 256]) {
    // SAFETY: getentropy accepts at most 256 writable bytes. It either
    // fills the entire buffer or fails. Abort without allocating or
    // unwinding if the OS cannot supply the randomness.
    unsafe {
        if libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) != 0 {
            libc::abort();
        }
    }
}

pub(super) fn reserve(length: usize) -> *mut u8 {
    // Anonymous pages are committed on first touch.
    let base = map(length);
    // Each domain touches only a few pages at a time in ranges far apart. If
    // the system backs all memory with huge pages where it can, each of those
    // would cost 2 MiB. This fails on kernels without huge pages.
    #[cfg(target_os = "linux")]
    if !base.is_null() {
        // SAFETY: The mapping is new and owned by the caller.
        preserving_errno(|| unsafe { libc::madvise(base.cast(), length, libc::MADV_NOHUGEPAGE) });
    }
    base
}

// Whether the heap decommits what it no longer needs. Discarded pages cost
// nothing here, so there is no need to.
pub(super) const DECOMMITS: bool = false;

// SAFETY: Never called.
pub(super) unsafe fn decommit(_base: *mut u8, _length: usize) -> usize {
    0
}

// SAFETY: The caller owns the interval.
#[inline(always)]
pub(super) unsafe fn commit(_base: *mut u8, _length: usize) -> bool {
    true
}

// Whether the system ended all other threads, wherever they were, before
// this one runs the last destructors. Only Windows does.
#[inline(always)]
pub(super) fn is_exiting() -> bool {
    false
}

// Wait while the value is as expected, or until woken. May return early.
#[cfg(target_os = "linux")]
pub(super) fn wait(value: &core::sync::atomic::AtomicU32, expected: u32) {
    // SAFETY: The futex word is valid and private to this process.
    preserving_errno(|| unsafe {
        libc::syscall(
            libc::SYS_futex,
            value.as_ptr(),
            libc::FUTEX_WAIT | libc::FUTEX_PRIVATE_FLAG,
            expected,
            null_mut::<libc::timespec>(),
        );
    });
}

#[cfg(target_os = "linux")]
pub(super) fn wake_one(value: &core::sync::atomic::AtomicU32) {
    // SAFETY: The futex word is valid and private to this process.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            value.as_ptr(),
            libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
            1,
        );
    }
}

// macOS has no public wait on an address before macOS 14.4. Yield instead.
#[cfg(not(target_os = "linux"))]
pub(super) fn wait(_value: &core::sync::atomic::AtomicU32, _expected: u32) {
    // SAFETY: sched_yield has no arguments.
    unsafe {
        libc::sched_yield();
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn wake_one(_value: &core::sync::atomic::AtomicU32) {}

pub(super) fn map(length: usize) -> *mut u8 {
    map_anonymous(null_mut(), length, libc::PROT_READ | libc::PROT_WRITE)
}

pub(super) fn can_reserve(length: usize) -> bool {
    // Mapping and unmapping a range this long takes a good part of the time
    // to start a small process. Without a limit there is always room.
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes to a local.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &raw mut limit) } == 0 && limit.rlim_cur == libc::RLIM_INFINITY {
        return true;
    }
    let base = map_anonymous(null_mut(), length, libc::PROT_NONE);
    if base.is_null() {
        return false;
    }
    // SAFETY: Release the entire unused probe.
    unsafe { unmap(base, length) };
    true
}

// A non-null address replaces the pages already mapped there.
fn map_anonymous(address: *mut u8, length: usize, protection: libc::c_int) -> *mut u8 {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
    let flags = if address.is_null() {
        flags
    } else {
        flags | libc::MAP_FIXED
    };
    #[cfg(target_os = "linux")]
    let (flags, fd) = (flags | libc::MAP_NORESERVE, -1);
    // Tag anonymous mappings so vmmap distinguishes AK from OS graphics allocations.
    #[cfg(target_os = "macos")]
    #[allow(deprecated)]
    let fd = unsafe { libc::VM_MAKE_TAG(libc::VM_MEMORY_APPLICATION_SPECIFIC_1 as u8) } as libc::c_int;
    // SAFETY: Anonymous private mapping. A fixed address is owned by the caller.
    let p = preserving_errno(|| unsafe { libc::mmap(address.cast(), length, protection, flags, fd, 0) });
    if p == libc::MAP_FAILED { null_mut() } else { p.cast() }
}

// How much more of a region a core dump includes at a time as the heap
// hands out its address space.
pub(super) const DUMP_GRANULE: usize = 1 << 20;
pub(super) const FIRST_GRANULE: usize = DUMP_GRANULE;

pub(super) const fn step(_so_far: usize, granule: usize) -> usize {
    granule
}

// A core dump written to a pipe, as to a crash reporter, includes every
// page of each touched mapping, so the untouched rest of a reservation
// would be written out as gigabytes of zeros. Keep a reservation out of
// core dumps, and include each part once the heap hands it out.
// SAFETY: The caller owns the page-aligned interval.
pub(super) unsafe fn set_dumpable(base: *mut u8, length: usize, dumpable: bool) {
    #[cfg(target_os = "linux")]
    preserving_errno(|| unsafe {
        let advice = if dumpable {
            libc::MADV_DODUMP
        } else {
            libc::MADV_DONTDUMP
        };
        libc::madvise(base.cast(), length, advice);
    });
    #[cfg(not(target_os = "linux"))]
    let _ = (base, length, dumpable);
}

// SAFETY: The caller owns an unused, page-aligned interval.
pub(super) unsafe fn guard(base: *mut u8, page: usize) -> bool {
    unsafe { libc::mprotect(base.cast(), page, libc::PROT_NONE) == 0 }
}

// SAFETY: base and length delimit an owned, unused mapping.
pub(super) unsafe fn unmap(base: *mut u8, length: usize) {
    unsafe {
        libc::munmap(base.cast(), length);
    }
}

// SAFETY: The whole aligned page interval belongs to the caller. There are
// no outstanding allocations or allocator metadata in this interval.
pub(super) unsafe fn discard(base: *mut u8, length: usize) -> usize {
    if length == 0 {
        return 0;
    }
    // The pages stay mapped until the kernel needs memory, so reusing them
    // before then takes no page fault.
    #[cfg(target_os = "linux")]
    let advice = libc::MADV_FREE;
    // MADV_FREE would leave the pages in the process footprint until the
    // kernel needs memory. The heap calls reuse() before handing out any
    // of these pages again, so the kernel counts them once more.
    #[cfg(target_os = "macos")]
    let advice = libc::MADV_FREE_REUSABLE;
    let result = preserving_errno(|| unsafe { libc::madvise(base.cast(), length, advice) });
    if result == 0 { length } else { 0 }
}

// Replace the pages with fresh anonymous memory. Unlike reusable pages,
// they only count toward the footprint again once they are written.
// SAFETY: base and length delimit an owned, unused, page-aligned interval.
#[cfg(target_os = "macos")]
pub(super) unsafe fn replace(base: *mut u8, length: usize) -> usize {
    if map_anonymous(base, length, libc::PROT_READ | libc::PROT_WRITE) == base {
        length
    } else {
        0
    }
}

// SAFETY: base and length delimit owned, page-aligned pages that the
// caller is about to hand out. Pages that were never discarded are fine.
#[cfg(target_os = "macos")]
pub(super) unsafe fn reuse(base: *mut u8, length: usize) {
    preserving_errno(|| unsafe {
        libc::madvise(base.cast(), length, libc::MADV_FREE_REUSE);
    });
}

pub(super) fn milliseconds() -> usize {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: time is writable and the clock is process-independent.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut time) } == 0 {
        time.tv_sec as usize * 1_000 + time.tv_nsec as usize / 1_000_000
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_does_not_change_adjacent_pages() {
        let page = page_size();
        assert!(matches!(page, 4096 | 16384));
        let base = map(4 * page);
        assert!(!base.is_null());
        assert!(base.addr().is_multiple_of(page));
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
    fn system_calls_that_fail_leave_errno_alone() {
        // SAFETY: No file has this descriptor.
        assert!(unsafe { libc::close(-1) } < 0);
        assert!(map(usize::MAX - page_size()).is_null());
        // Linux rejects advice for an address that is not aligned to a page.
        // Other systems may round it to pages that this test does not own.
        #[cfg(target_os = "linux")]
        {
            let page = page_size();
            let base = map(page);
            assert!(!base.is_null());
            // SAFETY: The page is exclusively owned.
            unsafe {
                assert_eq!(discard(base.add(1), page), 0);
                set_dumpable(base.add(1), page, false);
                unmap(base, page);
            }
            wait(&core::sync::atomic::AtomicU32::new(0), 1);
        }
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));
    }

    #[test]
    fn refill_uses_the_system_entropy_source() {
        let before = milliseconds();
        random(&mut [0; 256]);
        assert!(milliseconds() >= before);
    }
}
