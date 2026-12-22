/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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
fn querying_an_unused_heap_needs_no_reservation() {
    let heap = Allocator::new();
    let local = heap.uncached();
    local.collect();
    local.did_fork();
    drop(local);
    heap.collect();
    assert_eq!(heap.statistics().live_bytes, 0);
    assert!(heap.initialized().is_none());
}

#[test]
fn local_collection_releases_newly_idle_runs() {
    let heap = Allocator::new();
    let local = heap.local();
    let p = local.malloc(Domain::Data, 65536);
    assert!(!p.is_null());
    // SAFETY: This handle owns the allocation until free.
    unsafe {
        p.write_bytes(1, 65536);
        local.free(p);
    }
    let before = heap.statistics().returned_bytes;
    local.collect();
    let after = heap.statistics();
    assert_eq!(after.cached_bytes, 0);
    assert!(after.returned_bytes >= before + 65536);
    local.collect();
    assert_eq!(heap.statistics().returned_bytes, after.returned_bytes);
}

#[test]
fn idle_threads_share_a_sweep_but_explicit_collection_always_runs() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    let p = heap.allocate(Domain::Data, 65536, 1);
    assert!(!p.is_null());
    state.collect_if_due(100);
    // SAFETY: p is live and exclusively owned.
    unsafe { heap.free(p) };
    state.collect_if_due(100);
    assert_eq!(heap.statistics().cached_bytes, 65536);
    heap.collect();
    assert_eq!(heap.statistics().cached_bytes, 0);
}

#[test]
fn forced_collection_drains_the_cache_and_sweeps_partial_slabs() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    let local = heap.local();
    let keep = local.malloc(Domain::Data, 64);
    let release = local.malloc(Domain::Data, 64);
    assert!(!keep.is_null() && !release.is_null());
    // Keep the idle interval closed regardless of the host clock.
    state.collect_if_due(usize::MAX);
    // SAFETY: Both allocations belong to this test.
    unsafe { local.free(release) };
    assert!(heap.statistics().cached_bytes > 0);
    local.force_collect();
    let stats = heap.statistics();
    assert_eq!(stats.cached_bytes, 0);
    assert_eq!(stats.returned_bytes, (bins::SLAB_SIZE - state.page) as u64);
    // SAFETY: The first allocation is still live.
    unsafe { local.free(keep) };
}

#[test]
fn failed_discards_are_retried_on_the_next_sweep() {
    for size in [64, os::page_size()] {
        let heap = Allocator::new();
        let state = heap.state().unwrap();
        let first = heap.allocate(Domain::Data, size, 1);
        let second = heap.allocate(Domain::Data, size, 1);
        assert!(!first.is_null() && !second.is_null());

        // Test a partial slab and then an empty slab, or a hole and then
        // the unallocated tail of the run region.
        for pointer in [first, second] {
            // SAFETY: Each allocation belongs to this test and is freed once.
            unsafe { heap.free(pointer) };
            if pointer == first && size == 64 && state.page == bins::SLAB_SIZE {
                continue;
            }
            let before = heap.statistics();
            state.fail_next_discard.store(true, Ordering::Relaxed);
            heap.collect();
            assert!(!state.fail_next_discard.load(Ordering::Relaxed));
            let failed = heap.statistics();
            assert_eq!(failed.returned_bytes, before.returned_bytes);
            assert_eq!(failed.cached_bytes, before.cached_bytes);
            heap.collect();
            let retried = heap.statistics();
            assert!(retried.returned_bytes > before.returned_bytes);
            assert_eq!(retried.cached_bytes, 0);
        }
    }
}

#[test]
fn partial_slabs_survive_one_idle_sweep() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    // Touch enough slots to span two 4 KiB pages. Keep the first
    // slot live throughout both sweeps.
    let slots = [(); 5].map(|_| heap.allocate(Domain::Data, 1024, 1));
    assert!(slots.iter().all(|p| !p.is_null()));
    let keep = slots[0];
    // SAFETY: Each successful request covers 1024 bytes.
    unsafe {
        keep.write_bytes(0x5a, 1024);
        for &p in &slots[1..] {
            p.write_bytes(0x5a, 1024);
            heap.free(p);
        }
        state.collect_if_due(100);
        assert_eq!(heap.statistics().returned_bytes, 0);
        state.collect_if_due(101);
        assert_eq!(heap.statistics().returned_bytes, 0);
        state.collect_if_due(200);
        let returned = heap.statistics().returned_bytes;
        assert_eq!(returned, (bins::SLAB_SIZE - state.page) as u64);
        state.collect_if_due(300);
        assert_eq!(heap.statistics().returned_bytes, returned);
        assert_eq!(keep.read(), 0x5a);
        assert_eq!(keep.add(1023).read(), 0x5a);
        heap.free(keep);
    }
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

#[cfg(target_os = "linux")]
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
fn delayed_slots_and_forked_cache() {
    let heap = Allocator::new();
    let local = heap.local();
    let p = local.malloc(Domain::General, 64);
    assert!(!p.is_null());
    // SAFETY: Each slot is returned just once. The cache and simulated
    // single-threaded fork belong to this test alone.
    unsafe {
        local.free(p);
        for _ in 0..cache::DELAY {
            let q = local.malloc(Domain::General, 64);
            assert!(!q.is_null() && q != p);
            local.free(q);
        }
        let keep = local.malloc(Domain::ArrayBuffer, 96);
        assert!(!keep.is_null());
        keep.write(42);
        local.did_fork();
        assert_eq!(heap.statistics().live_bytes, 96);
        assert_eq!(keep.read(), 42);
        local.free(keep);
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
        bins::activate(heap.state().unwrap(), p);
        heap.free(p);
    }
}

#[test]
fn merging_subpage_holes_keeps_both_shared_pages_live() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    let quarter = state.page / 4;
    const MIDDLE: usize = 40 * 1024 * 1024 + 64;

    // Request runs directly so the two small holes lie entirely in
    // the pages shared with the outer allocations. Neither hole has
    // any whole pages to discard on its own.
    let [first, left, middle, right, last] =
        [quarter, quarter, MIDDLE, quarter, quarter].map(|size| state.large(Domain::Data as usize, size, 8));
    assert!(!first.is_null());
    assert_eq!(left, first.wrapping_add(quarter));
    assert_eq!(middle, left.wrapping_add(quarter));
    assert_eq!(right, middle.wrapping_add(MIDDLE));
    assert_eq!(last, right.wrapping_add(quarter));

    // SAFETY: Each run remains live until its own free. Check the
    // exact range as a lazy discard can leave the values intact.
    unsafe {
        first.add(quarter - 1).write(23);
        last.write(41);
        state.free_large(left);
        state.free_large(right);
        heap.collect();
        assert_eq!(heap.statistics().returned_bytes, 0);
        state.free_large(middle);
        heap.collect();
        assert_eq!(heap.statistics().returned_bytes, (MIDDLE - 64 - state.page) as u64);
        assert_eq!(first.add(quarter - 1).read(), 23);
        assert_eq!(last.read(), 41);
        state.free_large(first);
        state.free_large(last);
    }
}

#[test]
fn the_smallest_layout_keeps_all_domains_separate() {
    let heap = Allocator::new();
    let state = heap.initialize(Layout::MIN).unwrap();
    let local = heap.local();
    let bytes = state.layout.run_stride() - state.page;
    let blocks = Domain::ALL.map(|domain| {
        // Assign the only available slab to the densest class and take
        // the entire usable run region. A different class must now fail.
        let small = local.malloc(domain, 8);
        let large = local.malloc(domain, bytes);
        assert!(!small.is_null() && !large.is_null());
        assert_eq!(heap.reserved_domain(small), Some(domain));
        assert_eq!(heap.reserved_domain(large.wrapping_add(bytes - 1)), Some(domain));
        assert!(local.malloc(domain, 64).is_null());
        // SAFETY: Each allocation belongs to this thread until freed below.
        unsafe {
            small.write(domain as u8);
            large.add(bytes - 1).write(domain as u8);
        }
        (domain, small, large)
    });
    local.collect();
    for (domain, small, large) in blocks {
        // SAFETY: Collection preserves both live allocations.
        unsafe {
            assert_eq!(local.domain_of(small), domain);
            assert_eq!(local.domain_of(large), domain);
            assert_eq!(small.read(), domain as u8);
            assert_eq!(large.add(bytes - 1).read(), domain as u8);
            local.free(small);
            local.free(large);
        }
    }
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn exhausting_one_partition_does_not_consume_another() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    // Reserve, without touching, the whole range open to large objects.
    let bytes = state.layout.first_run_shard_stride() - state.layout.run_stagger(0) - state.page;
    let p = heap.allocate(Domain::General, bytes, 1);
    assert!(!p.is_null());
    assert_eq!(state.run_partition(p), 0);
    assert!(heap.allocate(Domain::General, state.page * 4, 1 << 22).is_null());
    let q = heap.allocate(Domain::ArrayBuffer, state.page * 4, 1 << 22);
    assert!(!q.is_null());
    assert_eq!(state.run_partition(q), 1);
    // SAFETY: Both allocations are live and belong to this heap.
    unsafe {
        assert!(heap.reallocate(Domain::General, p, bytes + 1).is_null());
        assert_eq!(heap.usable_size(p), bytes);
        heap.free(p);
        heap.free(q);
    }
}

#[test]
fn the_first_runs_of_the_partitions_do_not_share_low_address_bits() {
    const SPAN: usize = 1 << 21;
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    assert_ne!(state.layout.run_stagger(0), 0);
    let mut starts = Domain::ALL.map(|domain| {
        let p = heap.allocate(domain, 1 << 20, 16);
        assert!(!p.is_null());
        assert_eq!(heap.reserved_domain(p), Some(domain));
        let start = p.addr() % SPAN;
        // SAFETY: p is live and belongs to this heap.
        unsafe { heap.free(p) };
        start
    });
    starts.sort();
    assert!(starts.windows(2).all(|pair| pair[1] - pair[0] >= 64 * 1024));
}

#[test]
fn storage_stays_in_its_partition_across_emptying_and_reuse() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    let local = heap.local();
    for domain in Domain::ALL.into_iter().chain(Domain::ALL.into_iter().rev()) {
        for (size, alignment) in [(16, 1), (704, 1), (8192, 1), (5001, 128), (42001, 1), (16, 1 << 22)] {
            let p = local.allocate(domain, size, alignment);
            assert!(!p.is_null());
            let i = state.tag(p).index;
            let owner = if i < classes::COUNT {
                i / classes::CLASSES
            } else {
                state.run_partition(p)
            };
            assert_eq!(owner, domain as usize);
            // SAFETY: p is live and exclusively owned.
            unsafe { local.free(p) };
        }
        let p = local.calloc_in(domain, 32, 3);
        assert!(!p.is_null());
        assert_eq!(state.tag(p).index / classes::CLASSES, domain as usize);
        // SAFETY: p includes the 96 zeroed bytes.
        unsafe {
            assert_eq!(p.cast::<[u8; 96]>().read(), [0u8; 96]);
            local.free(p);
        }
        local.flush();
        heap.collect();
    }
    assert!(local.calloc_in(Domain::ArrayBuffer, usize::MAX, 2).is_null());
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn small_layouts_can_have_multiple_slab_shards_and_only_one_run_shard() {
    let heap = Allocator::new();
    let layout = Layout { slab_stride: 32 << 20 };
    assert_eq!(layout.run_shard_stride(), 0);
    let state = heap.initialize(layout).unwrap();
    let _first = heap.local();
    let second = heap.local();
    assert_eq!(state.shards_in_use(), classes::SHARDS.min(2));
    let small = second.malloc(Domain::Data, 64);
    let large = second.malloc(Domain::Data, 4096);
    assert!(!small.is_null() && !large.is_null());
    assert_eq!(heap.statistics().live_bytes, 64 + 4096);
    // SAFETY: Both allocations belong to this handle.
    unsafe {
        second.free(small);
        second.free(large);
    }
    second.flush();
    heap.collect();
    assert_eq!(heap.statistics().cached_bytes, 0);
}

#[test]
fn run_shards_stay_in_their_partition_and_accept_frees_from_other_threads() {
    let heap = Allocator::new();
    let state = heap.state().unwrap();
    assert_ne!(state.layout.run_shard_stride(), 0);
    let locals: std::vec::Vec<_> = (0..classes::SHARDS + 1).map(|_| heap.local()).collect();
    let mut blocks = std::vec::Vec::new();
    for local in &locals {
        for domain in Domain::ALL {
            for size in [1025, 4096, 65536, 65537, 1 << 20] {
                let p = local.allocate(domain, size, 16);
                assert!(!p.is_null());
                let shard = if size <= 65536 { local.shard() } else { 0 };
                assert_eq!(state.run_index(p), shard * PARTITIONS + domain as usize);
                assert_eq!(heap.reserved_domain(p), Some(domain));
                // SAFETY: p is live and has at least size bytes.
                unsafe {
                    p.write(domain as u8);
                    p.add(size - 1).write(domain as u8);
                }
                blocks.push((domain, p, size));
            }
        }
    }
    // Grow past the limit in place or by moving, then free elsewhere.
    for (k, (domain, p, size)) in blocks.into_iter().enumerate() {
        let local = &locals[k % locals.len()];
        // SAFETY: Each block is live until freed here.
        unsafe {
            assert_eq!(p.add(size - 1).read(), domain as u8);
            let q = local.reallocate(domain, p, 3 * size);
            assert_eq!(q.read(), domain as u8);
            assert_eq!(q.add(size - 1).read(), domain as u8);
            assert_eq!(local.domain_of(q), domain);
            local.free(q);
        }
    }
    heap.collect();
    let total = heap.statistics();
    assert_eq!((total.live_bytes, total.cached_bytes), (0, 0));
}
