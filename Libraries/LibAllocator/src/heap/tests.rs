/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

extern crate std;

use super::*;

#[test]
fn reserved_domains_exclude_side_metadata() {
    let heap = Allocator::new();
    assert_eq!(heap.reserved_domain(ptr::null()), None);
    assert!(heap.initialized().is_none());

    let state = heap.state().unwrap();
    let layout = state.layout;
    let slabs = state.data;
    let runs = slabs.wrapping_add(layout.slab_bytes());
    assert_eq!(heap.reserved_domain(slabs.wrapping_sub(bins::SLAB_SIZE + 1)), None);
    for domain in Domain::ALL {
        let slab = slabs.wrapping_add(domain as usize * layout.slab_stride);
        let run = runs.wrapping_add(domain as usize * layout.run_stride());
        assert_eq!(heap.reserved_domain(slab), Some(domain));
        assert_eq!(heap.reserved_domain(run), Some(domain));
    }
    assert_eq!(
        heap.reserved_domain(runs.wrapping_add(PARTITIONS * layout.run_stride())),
        None
    );
}

#[test]
fn statistics_exclude_cached_and_delayed_slots() {
    let heap = Allocator::new();
    let a = heap.local();
    let b = heap.local();
    let mut live = 0;
    let slots = [8, 24, 40, 96, 512, 640, 1024, 8192, 16384, 32768, 65537].map(|size| {
        let p = a.allocate(Domain::ArrayBuffer, size, 8);
        assert!(!p.is_null());
        // SAFETY: Each successful request below is still live.
        live += unsafe { a.usable_size(p) };
        p
    });
    assert_eq!(heap.statistics().live_bytes, live);
    for p in slots {
        // SAFETY: All pointers belong to this allocator and each is
        // transferred to the second cache just once.
        unsafe {
            live -= b.usable_size(p);
            b.free(p);
        }
        assert_eq!(heap.statistics().live_bytes, live);
    }
    assert_eq!(live, 0);
    assert!(heap.statistics().cached_bytes > 0);
    a.flush();
    b.flush();
    heap.collect();
    assert_eq!(heap.statistics().cached_bytes, 0);
}

#[test]
fn payload_regions_have_inaccessible_boundaries() {
    let heap = Allocator::new();
    let state = heap.initialize(Layout::MIN).unwrap();
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let inaccessible = |addr| {
        maps.lines().any(|line| {
            let mut fields = line.split_ascii_whitespace();
            let range = fields.next().unwrap();
            if !fields.next().unwrap().starts_with("---") {
                return false;
            }
            let (lo, hi) = range.split_once('-').unwrap();
            (usize::from_str_radix(lo, 16).unwrap()..usize::from_str_radix(hi, 16).unwrap()).contains(&addr)
        })
    };
    for i in 0..=PARTITIONS {
        assert!(inaccessible(
            state.data.addr() + i * state.layout.slab_stride - state.page
        ));
    }
    for i in 1..=PARTITIONS {
        assert!(inaccessible(
            state.data.addr() + state.layout.slab_bytes() + i * state.layout.run_stride() - state.page
        ));
    }
}

#[test]
fn other_domains_cannot_advance_object_reuse() {
    let heap = Allocator::new();
    let local = heap.local();
    let object = local.malloc(Domain::Object, 64);
    assert!(!object.is_null());
    // SAFETY: Free each successful request once through its owning heap.
    unsafe {
        local.free(object);
        for domain in Domain::ALL {
            if domain == Domain::Object {
                continue;
            }
            for _ in 0..cache::DELAY * 2 {
                let p = local.malloc(domain, 64);
                assert!(!p.is_null());
                local.free(p);
            }
        }
        for _ in 0..cache::DELAY {
            let p = local.malloc(Domain::Object, 64);
            assert!(!p.is_null() && p != object);
            local.free(p);
        }
    }
    local.flush();
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn only_one_thread_can_claim_a_slot() {
    let heap = Allocator::new();
    let p = heap.allocate(Domain::General, 80, 1);
    assert!(!p.is_null());
    let address = p.expose_provenance();
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let claim = || {
            let state = heap.state().unwrap();
            let p = ptr::with_exposed_provenance_mut(address);
            let tag = state.tag(p);
            start.wait();
            // Both threads inspect only permanent atomic metadata.
            unsafe { tag.try_release(state.data, p) }
        };
        let thread = scope.spawn(claim);
        assert_ne!(claim(), thread.join().unwrap());
    });
    // The winning thread cleared the bit without returning the slot.
    // Recreate the live state before releasing it through the public API.
    unsafe {
        bins::activate(heap.state().unwrap().data, p);
        heap.free(p);
    }
}
