/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Compatibility entry points. Rust owns the process heap and TLS lifetime.
//! A foreign domain ID is checked before it ever becomes a Rust enum.

#![cfg(all(
    feature = "native-heap",
    not(miri),
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    target_pointer_width = "64"
))]

use liballocator::{Domain, process};
use std::ptr::null_mut;

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_allocator_alloc(id: u8, size: usize, alignment: usize) -> *mut u8 {
    let Ok(domain) = Domain::try_from(id) else {
        return null_mut();
    };
    // SAFETY: Foreign callers supply the classification for the allocation.
    // The ID has also passed the domain range check above.
    unsafe { process::with_ffi_heap(|heap| heap.allocate(domain, size, alignment)) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_allocator_realloc(id: u8, p: *mut u8, size: usize) -> *mut u8 {
    let Ok(domain) = Domain::try_from(id) else {
        return null_mut();
    };
    // SAFETY: The caller classifies the replacement and exclusively
    // owns p, which is null or from this process heap.
    unsafe { process::with_ffi_heap(|heap| heap.reallocate(domain, p, size)) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_allocator_free(p: *mut u8) {
    if !p.is_null() {
        // SAFETY: The caller transferred ownership of a live allocation.
        unsafe {
            process::with_ffi_heap(|heap| heap.free(p));
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_allocator_usable_size(p: *const u8) -> usize {
    // SAFETY: p is null or live for the duration of this call.
    unsafe { process::with_ffi_heap(|heap| heap.usable_size(p.cast_mut())) }
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_allocator_collect(force: bool) {
    if force {
        process::force_collect();
    } else {
        process::collect();
    }
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_allocator_did_fork() {
    process::did_fork();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_outlives_the_allocating_thread() {
        let address = std::thread::spawn(|| unsafe {
            let p = ladybird_allocator_alloc(Domain::String as u8, 33, 1);
            assert!(!p.is_null());
            p.write_bytes(0x5a, 33);
            p.expose_provenance()
        })
        .join()
        .unwrap();
        unsafe {
            let p = std::ptr::with_exposed_provenance_mut::<u8>(address);
            assert_eq!(p.add(32).read(), 0x5a);
            assert!(ladybird_allocator_usable_size(p) >= 33);
            assert_eq!(process::with_ffi_heap(|heap| heap.domain_of(p)), Domain::String);
            ladybird_allocator_free(p);
            ladybird_allocator_collect(true);
        }
    }

    #[test]
    fn invalid_domains_fail_without_consuming_the_old_allocation() {
        unsafe {
            let p = ladybird_allocator_alloc(Domain::Object as u8, 88, 8);
            assert!(!p.is_null());
            p.write(123);
            assert!(ladybird_allocator_alloc(u8::MAX, 88, 8).is_null());
            assert!(ladybird_allocator_alloc(Domain::Data as u8, 88, 0).is_null());
            assert!(ladybird_allocator_alloc(Domain::Data as u8, 88, 3).is_null());
            assert!(ladybird_allocator_realloc(u8::MAX, p, 99).is_null());
            assert_eq!(p.read(), 123);
            let q = ladybird_allocator_realloc(Domain::Data as u8, p, 88);
            assert!(!q.is_null());
            assert_ne!(p, q);
            assert_eq!(q.read(), 123);
            assert_eq!(process::with_ffi_heap(|heap| heap.domain_of(q)), Domain::Data);
            ladybird_allocator_free(q);
            ladybird_allocator_free(null_mut());
        }
    }
}
