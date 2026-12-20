/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Keep this test in its own executable. RLIMIT_AS applies to the whole process.

#![cfg(all(ladybird_native_heap, target_os = "linux"))]

use liballocator::{Allocator, Domain};

#[test]
fn retry_a_failed_reservation_under_an_address_space_limit() {
    let mut original = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes to a local. sysconf takes no pointers.
    let page = unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_AS, &raw mut original), 0);
        libc::sysconf(libc::_SC_PAGESIZE) as u64
    };
    let set_limit = |bytes| {
        let limit = libc::rlimit {
            rlim_cur: bytes,
            ..original
        };
        // SAFETY: The hard limit is unchanged. The kernel reads a local.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &raw const limit) }, 0);
    };
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
    let used = statm.split_ascii_whitespace().next().unwrap().parse::<u64>().unwrap() * page;
    const BUDGET: u64 = 128 * 1024 * 1024;

    let heap = Allocator::new();
    set_limit(0);
    let local = heap.local();
    let failed = local.malloc(Domain::Data, 8);
    set_limit(original.rlim_cur.min(used + BUDGET));
    let small = local.malloc(Domain::Data, 8);
    let large = local.malloc(Domain::Object, 65536);
    set_limit(original.rlim_cur);

    assert!(failed.is_null());
    assert!(!small.is_null() && !large.is_null());
    assert_eq!(heap.reserved_domain(small), Some(Domain::Data));
    assert_eq!(heap.reserved_domain(large), Some(Domain::Object));
    // SAFETY: Both allocations remain live in the original heap. Raising
    // the limit must not change its layout or permit an oversized resize.
    unsafe {
        large.write(42);
        assert!(local.reallocate(Domain::Object, large, BUDGET as usize).is_null());
        assert_eq!(large.read(), 42);
        local.free(small);
        local.free(large);
    }
    assert_eq!(heap.statistics().live_bytes, 0);
}
