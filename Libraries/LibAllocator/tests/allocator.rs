/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(ladybird_native_heap)]

use liballocator::{Allocator, Domain, PARTITIONS};

fn page_size() -> usize {
    #[cfg(unix)]
    // SAFETY: sysconf has no pointer arguments.
    return unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    // x64 Windows always uses 4 KiB pages.
    #[cfg(windows)]
    return 4096;
}

#[test]
fn alignment_capacity_and_reallocation() {
    let heap = Allocator::new();
    for size in [0, 1, 8, 9, 257, 2048, 2049, 32768, 32769, 100000] {
        for alignment in [1, 16, 128, 4096, 32768, 65536, 1048576] {
            let p = heap.allocate(Domain::Data, size, alignment);
            assert!(!p.is_null());
            assert!(p.addr().is_multiple_of(alignment));
            unsafe {
                let capacity = heap.usable_size(p);
                assert!(capacity >= size.max(1));
                p.write_bytes(0xab, capacity);
                assert!(heap.reallocate(Domain::Data, p, usize::MAX).is_null());
                let q = heap.reallocate(Domain::Layout, p, capacity + 1);
                assert!(!q.is_null());
                assert!((0..capacity).all(|n| q.add(n).read() == 0xab));
                let r = heap.reallocate(Domain::Layout, q, 0);
                assert!(!r.is_null());
                heap.free(r);
            }
        }
    }
    assert_eq!(heap.statistics().live_bytes, 0);
    assert_eq!(heap.statistics().slab_bytes, 0);
}

#[test]
fn reuse_and_collection() {
    let heap = Allocator::new();
    let mut pointers = Vec::new();
    for i in 0..100 {
        let p = heap.allocate(Domain::General, 1536, 1);
        assert!(!p.is_null());
        unsafe {
            p.write_bytes(i, 1536);
        }
        pointers.push(p);
    }
    for (i, p) in pointers.iter_mut().enumerate() {
        if i % 10 != 2 {
            unsafe {
                heap.free(*p);
            }
            *p = std::ptr::null_mut();
        }
    }
    heap.collect();
    let returned = heap.statistics().returned_bytes;
    heap.collect();
    assert_eq!(heap.statistics().returned_bytes, returned);
    for (i, p) in pointers.into_iter().enumerate() {
        if !p.is_null() {
            unsafe {
                assert!((0..1536).all(|n| p.add(n).read() == i as u8));
                heap.free(p);
            }
        }
    }
    heap.collect();
    assert!(heap.statistics().returned_bytes > returned);
    assert_eq!(heap.statistics().slab_bytes, 0);
}

#[test]
fn calloc_clears_reused_storage_before_and_after_collection() {
    let heap = Allocator::new();
    // Bypass thread caches so both paths reuse the same slot or run.
    let local = heap.uncached();
    for domain in [Domain::Data, Domain::Pointers, Domain::Object] {
        for size in [32768, 256 * 1024] {
            let mut p = local.malloc(domain, size);
            assert!(!p.is_null());
            for collect in [false, true] {
                // SAFETY: p is live and covers size bytes on each iteration.
                unsafe {
                    p.write_bytes(0xa5, size);
                    local.free(p);
                }
                if collect {
                    heap.collect();
                }
                assert_eq!(heap.reserved_domain(p), Some(domain));
                let q = local.calloc_in(domain, size / 8, 8);
                assert_eq!(q, p);
                p = q;
                // SAFETY: calloc initialized the whole allocation.
                assert!((0..size).all(|i| unsafe { p.add(i).read() } == 0));
            }
            // SAFETY: Release the final calloc result exactly once.
            unsafe { local.free(p) };
        }
    }
}

#[test]
fn partitions_and_instances_are_independent() {
    let heap = Allocator::new();
    let other = Allocator::new();
    let p = heap.allocate(Domain::General, 8, 1);
    let q = heap.allocate(Domain::ArrayBuffer, 8, 1);
    assert_ne!(p.addr() / 65536, q.addr() / 65536);
    assert_eq!(other.statistics().live_bytes, 0);
    assert!(Domain::try_from(PARTITIONS as u8).is_err());
    assert!(heap.allocate(Domain::General, 1, 3).is_null());
    assert!(heap.calloc(usize::MAX, 2).is_null());
    unsafe {
        p.write_bytes(0xff, 8);
        heap.free(p);
        let zeroed = heap.calloc(2, 4);
        assert_eq!(zeroed, p);
        assert_eq!(zeroed.cast::<u64>().read(), 0);
        heap.free(q);
        heap.free(zeroed);
        heap.free(std::ptr::null_mut());
    }
}

#[test]
fn concurrent_allocations_and_remote_frees() {
    let heap = Allocator::new();
    std::thread::scope(|scope| {
        for partition in Domain::ALL {
            let heap = &heap;
            let (send, recv) = std::sync::mpsc::channel();
            scope.spawn(move || {
                for i in 1..=4096 {
                    let p = heap.allocate(partition, i, 1);
                    assert!(!p.is_null());
                    unsafe {
                        p.write_bytes(42, i);
                    }
                    send.send(p.expose_provenance()).unwrap();
                }
            });
            scope.spawn(move || {
                for (i, address) in recv.iter().enumerate() {
                    let p = std::ptr::with_exposed_provenance_mut::<u8>(address);
                    unsafe {
                        assert_eq!(p.add(i).read(), 42);
                        heap.free(p);
                    }
                }
            });
        }
    });
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn adjacent_large_runs_are_reused_and_collectable() {
    let heap = Allocator::new();
    // Measure exactly the space occupied by these runs. A larger alignment
    // could leave a leading hole between the mapping base and the first run.
    // Stay under the 256 KiB of dirty runs a domain keeps on macOS, so the
    // freed runs remain cached until the collection.
    const COUNT: usize = 3;
    let pointers: Vec<_> = (0..COUNT)
        .map(|_| heap.allocate(Domain::ArrayBuffer, 65536, 16384))
        .collect();
    for pair in pointers.windows(2) {
        assert_eq!(pair[0].addr() + 65536, pair[1].addr());
    }
    let first = pointers[0];
    for p in pointers {
        assert!(!p.is_null());
        unsafe {
            heap.free(p);
        }
    }
    let cached = heap.statistics().cached_bytes;
    assert_eq!(cached, COUNT * 65536);
    let p = heap.allocate(Domain::ArrayBuffer, 65536, 16384);
    assert!(!p.is_null());
    assert_eq!(p, first);
    unsafe {
        p.write_bytes(1, 65536);
    }
    heap.collect();
    assert_eq!(heap.statistics().cached_bytes, 0);
    unsafe {
        assert_eq!(p.add(65535).read(), 1);
        heap.free(p);
    }
    heap.collect();
    assert_eq!(heap.statistics().returned_bytes, cached as u64);
}

#[test]
fn resize_into_a_gap_and_return_the_unused_suffix() {
    let heap = Allocator::new();
    let local = heap.local();
    // Even half of UNIT must be larger than the largest slab class.
    const UNIT: usize = 128 * 1024;
    unsafe {
        let a = local.malloc(Domain::General, UNIT);
        let b = local.malloc(Domain::General, UNIT);
        let c = local.malloc(Domain::General, UNIT);
        assert!(!a.is_null() && !b.is_null() && !c.is_null());
        a.write_bytes(0x49, UNIT);
        c.write_bytes(0x7d, UNIT);
        local.free(b);
        assert_eq!(local.reallocate(Domain::General, a, UNIT + UNIT / 2), a);
        assert_eq!(local.usable_size(a), UNIT + UNIT / 2);
        let d = local.malloc(Domain::General, UNIT / 2);
        assert_eq!(d, b.add(UNIT / 2));
        local.free(d);
        assert_eq!(local.reallocate(Domain::General, a, UNIT / 2), a);
        let e = local.malloc(Domain::General, UNIT + UNIT / 2);
        assert_eq!(e, a.add(UNIT / 2));
        e.write_bytes(0xff, UNIT + UNIT / 2);
        assert_eq!(local.reallocate(Domain::General, c, UNIT * 3), c);
        heap.collect();
        assert!((0..UNIT / 2).all(|n| a.add(n).read() == 0x49));
        assert!((0..UNIT).all(|n| c.add(n).read() == 0x7d));
        local.free(a);
        local.free(c);
        local.free(e);
        heap.collect();
    }
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn changing_partition_moves_an_over_aligned_run() {
    let heap = Allocator::new();
    let local = heap.local();
    const ALIGNMENT: usize = 4 * 1024 * 1024;
    unsafe {
        let p = local.allocate(Domain::Layout, 73, ALIGNMENT);
        assert!(!p.is_null() && p.addr().is_multiple_of(ALIGNMENT));
        p.write_bytes(0x28, 73);
        assert!(local.reallocate(Domain::Layout, p, usize::MAX).is_null());
        assert_eq!(local.domain_of(p), Domain::Layout);
        let q = local.reallocate(Domain::General, p, 73);
        assert_ne!(p, q);
        assert!(!q.is_null());
        assert_eq!(local.domain_of(q), Domain::General);
        assert_eq!(q.add(72).read(), 0x28);
        local.free(q);
        local.flush();
    }
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn multiple_caches_and_collectors_share_a_partition() {
    let heap = Allocator::new();
    // Sizes around slot, slab and OS page boundaries. Include large runs
    // and oscillate across classes to force empty slabs to change hands.
    const SIZES: [usize; 19] = [
        1, 8, 16, 24, 64, 127, 255, 480, 512, 1001, 1024, 1025, 2049, 4095, 4096, 4097, 16383, 16385, 65539,
    ];
    std::thread::scope(|scope| {
        for worker in 0..3 {
            let heap = &heap;
            let (send, recv) = std::sync::mpsc::sync_channel(256);
            scope.spawn(move || {
                let local = heap.local();
                for i in 0..4096 {
                    let bytes = SIZES[(i / 11 + worker) % SIZES.len()];
                    let p = local.malloc(Domain::General, bytes);
                    assert!(!p.is_null());
                    unsafe {
                        let usable = local.usable_size(p);
                        assert!(usable >= bytes);
                        p.write_bytes((i % 255 + 1) as u8, usable);
                        send.send((p.expose_provenance(), usable)).unwrap();
                    }
                }
            });
            scope.spawn(move || {
                let local = heap.local();
                for (i, (address, usable)) in recv.iter().enumerate() {
                    let p = std::ptr::with_exposed_provenance_mut::<u8>(address);
                    unsafe {
                        assert_eq!(local.usable_size(p), usable);
                        let value = (i % 255 + 1) as u8;
                        for n in (0..usable).step_by(4093) {
                            assert_eq!(p.add(n).read(), value);
                        }
                        assert_eq!(p.add(usable - 1).read(), value);
                        local.free(p);
                    }
                    if i % 256 == 0 {
                        local.flush();
                        heap.collect();
                    }
                }
            });
        }
    });
    heap.collect();
    assert_eq!(heap.statistics().live_bytes, 0);
    assert_eq!(heap.statistics().slab_bytes, 0);
}

#[test]
fn size_classes_preserve_alignment_and_distinct_live_slots() {
    let heap = Allocator::new();
    let local = heap.local();
    for size in 0..=32769 {
        let partition = Domain::ALL[size % PARTITIONS];
        let p = local.malloc(partition, size);
        assert!(!p.is_null());
        assert!(p.addr().is_multiple_of(if size <= 8 { 8 } else { 16 }));
        unsafe {
            let capacity = heap.usable_size(p);
            assert!(capacity >= size.max(1));
            p.write(0x5a);
            p.add(capacity - 1).write(0x5a);
            let q = local.malloc(partition, size);
            assert!(!q.is_null() && q.addr().abs_diff(p.addr()) >= capacity);
            assert_eq!(heap.usable_size(q), capacity);
            assert_eq!(p.read(), 0x5a);
            assert_eq!(p.add(capacity - 1).read(), 0x5a);
            local.free(q);
            local.free(p);
        }
    }
    local.flush();
    assert_eq!(heap.statistics().live_bytes, 0);
}

#[test]
fn narrow_strides_require_an_explicit_alignment() {
    let heap = Allocator::new();
    let local = heap.local();
    for bytes in [17, 24, 40, 56, 71, 120] {
        let mut live = vec![];
        for _ in 0..64 {
            let p = local.allocate(Domain::Opaque, bytes, 8);
            let q = local.allocate(Domain::Opaque, bytes, 16);
            let r = local.malloc(Domain::Opaque, bytes);
            assert!(!p.is_null() && !q.is_null() && !r.is_null());
            assert!(p.addr().is_multiple_of(8));
            assert!(q.addr().is_multiple_of(16));
            assert!(r.addr().is_multiple_of(16));
            // SAFETY: p, q and r are independent, freshly allocated slots.
            unsafe {
                assert_eq!(local.usable_size(p), bytes.next_multiple_of(8));
                assert!(local.usable_size(q) >= bytes.next_multiple_of(16));
                assert!(local.usable_size(r) >= bytes.next_multiple_of(16));
            }
            live.extend([p, q, r]);
        }
        for p in live {
            // SAFETY: The vector holds exactly one copy of each live pointer.
            unsafe { local.free(p) };
        }
    }
}

#[test]
fn raw_resize_restores_natural_alignment() {
    let heap = Allocator::new();
    let local = heap.local();
    let mut live = vec![];
    for _ in 0..64 {
        let p = local.allocate(Domain::Data, 24, 8);
        assert!(!p.is_null());
        // SAFETY: The first 16 bytes are in this freshly allocated slot.
        unsafe { p.write_bytes(0x5a, 16) };
        live.push(p);
    }

    for p in live {
        // SAFETY: The pointers are distinct and each resize consumes its source on success.
        unsafe {
            let q = local.reallocate(Domain::Data, p, 16);
            assert!(!q.is_null());
            assert!(q.addr().is_multiple_of(16));
            assert!((0..16).all(|n| q.add(n).read() == 0x5a));
            local.free(q);
        }
    }
}

#[test]
fn aligned_pointer_chunks_keep_their_stride_and_domain() {
    let heap = Allocator::new();
    let local = heap.local();
    let mut live = vec![];
    for _ in 0..256 {
        let p = local.allocate(Domain::Pointers, 576, 64);
        assert!(!p.is_null());
        assert!(p.addr().is_multiple_of(64));
        // SAFETY: p is a freshly allocated slot.
        unsafe {
            assert_eq!(local.usable_size(p), 576);
            assert_eq!(local.domain_of(p), Domain::Pointers);
        }
        live.push(p);
    }
    for p in live {
        // SAFETY: Each slot is returned once.
        unsafe { local.free(p) };
    }
}

#[test]
fn small_aligned_allocations_use_the_next_matching_size_class() {
    let heap = Allocator::new();
    for alignment in [32, 64, 128, 256, 512] {
        let local = heap.local();
        let size = alignment + 1;
        let a = local.allocate(Domain::Data, size, alignment);
        let b = local.allocate(Domain::Data, size, alignment);
        assert!(!a.is_null() && !b.is_null());
        assert!(a.addr().is_multiple_of(alignment));
        assert!(b.addr().is_multiple_of(alignment));
        unsafe {
            assert_eq!(local.usable_size(a), 2 * alignment);
            assert_eq!(local.usable_size(b), 2 * alignment);
            local.free(a);
            local.free(b);
        }
    }
}

/// Linux leaves discarded pages in place until it wants the memory. This makes it take them now, and checks that only
/// pages whose index `may_stay` accepts are still there. A page in use loses its contents if it was discarded by
/// mistake. One that was not discarded keeps them, but may be in swap.
///
/// # Safety
///
/// The range must be mapped.
#[cfg(target_os = "linux")]
unsafe fn page_out_all_but(base: *mut u8, length: usize, may_stay: impl Fn(usize) -> bool) {
    // NB: The kernel skips a page that something else holds at the moment, so ask again for those that are left.
    const ATTEMPTS: usize = 1000;
    let mut resident = vec![0u8; length / page_size()];
    for _ in 0..ATTEMPTS {
        // SAFETY: The caller keeps the range mapped.
        unsafe {
            assert_eq!(libc::madvise(base.cast(), length, libc::MADV_PAGEOUT), 0);
            assert_eq!(libc::mincore(base.cast(), length, resident.as_mut_ptr()), 0);
        }
        if resident
            .iter()
            .enumerate()
            .all(|(i, status)| status & 1 == 0 || may_stay(i))
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("pages that were free are still resident: {resident:?}");
}

/// Keeps the calling thread on one CPU. The kernel collects discarded pages in a list for each CPU, and paging out
/// only takes those in the list of the CPU it runs on.
#[cfg(target_os = "linux")]
fn stay_on_one_cpu() {
    // SAFETY: The set is plain data, and the calls only read it.
    unsafe {
        let mut cpus: libc::cpu_set_t = core::mem::zeroed();
        libc::CPU_SET(libc::sched_getcpu() as usize, &mut cpus);
        assert_eq!(libc::sched_setaffinity(0, size_of::<libc::cpu_set_t>(), &cpus), 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn collection_keeps_both_pages_of_a_straddling_slot() {
    stay_on_one_cpu();
    let heap = Allocator::new();
    let page = page_size();
    const STRIDE: usize = 576;
    const SLAB: usize = 16384;
    let mut pointers = Vec::new();
    for _ in 0..SLAB / STRIDE {
        let p = heap.allocate(Domain::General, STRIDE, 1);
        assert!(!p.is_null());
        // SAFETY: Each successful request covers STRIDE bytes.
        unsafe { p.write_bytes(0x5a, STRIDE) };
        pointers.push(p);
    }
    let base = pointers[0];
    let keep = pointers[7];
    // This slot crosses the first 4 KiB boundary.
    assert_eq!(keep, base.wrapping_add(4032));
    for p in pointers {
        if p != keep {
            // SAFETY: No allocation has been freed twice.
            unsafe { heap.free(p) };
        }
    }
    heap.collect();
    // Only the pages after the slot are free.
    let kept = (4032 + STRIDE).next_multiple_of(page);
    assert_eq!(heap.statistics().returned_bytes as usize, SLAB - kept);
    // SAFETY: The slab is mapped until the heap drops. Only keep is live.
    unsafe {
        page_out_all_but(base, SLAB, |i| i * page < kept);
        assert_eq!(keep.read(), 0x5a);
        assert_eq!(keep.add(STRIDE - 1).read(), 0x5a);
        heap.free(keep);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn collection_discards_only_free_runs_between_live_pages() {
    stay_on_one_cpu();
    let heap = Allocator::new();
    let page = page_size();
    let count = 65536 / page;
    let mut pointers = Vec::new();
    for _ in 0..count {
        let p = heap.allocate(Domain::General, page, 1);
        assert!(!p.is_null() && p.addr().is_multiple_of(page));
        unsafe { p.write_bytes(0xa5, page) };
        pointers.push(p);
    }
    let base = pointers[0];
    for (i, &p) in pointers.iter().enumerate() {
        assert_eq!(p, base.wrapping_add(i * page));
        if i != 0 && i != count - 1 {
            unsafe { heap.free(p) };
        }
    }
    heap.collect();
    assert_eq!(heap.statistics().returned_bytes as usize, (count - 2) * page);
    unsafe {
        // The entire range is still mapped, including the discarded pages.
        page_out_all_but(base, page * count, |i| i == 0 || i == count - 1);
        let last = pointers[count - 1];
        assert_eq!(base.add(page - 1).read(), 0xa5);
        assert_eq!(last.read(), 0xa5);
        heap.free(base);
        heap.free(last);
    }
}

#[test]
fn growing_whole_page_buffers_can_double_in_place() {
    let heap = Allocator::new();
    let local = heap.local();
    let page = page_size();
    let first = local.malloc(Domain::General, page / 2);
    assert!(!first.is_null());
    unsafe {
        first.write_bytes(1, page / 2);
        let p = local.reallocate(Domain::General, first, page);
        assert!(!p.is_null());
        assert_eq!(p.add(page / 2 - 1).read(), 1);
        p.write_bytes(2, page);
        let q = local.reallocate(Domain::General, p, 2 * page);
        assert_eq!(p, q);
        assert_eq!(local.usable_size(q), 2 * page);
        assert_eq!(q.add(page - 1).read(), 2);
        q.add(page).write_bytes(3, page);

        // A live right neighbor prevents the next in-place growth.
        let guard = local.malloc(Domain::General, 65536);
        assert!(!guard.is_null());
        guard.write(4);
        let r = local.reallocate(Domain::General, q, 4 * page);
        assert!(!r.is_null());
        assert_ne!(q, r);
        assert_eq!(r.add(page - 1).read(), 2);
        assert_eq!(r.add(2 * page - 1).read(), 3);
        assert_eq!(guard.read(), 4);
        local.free(guard);
        local.free(r);
    }
}

#[test]
fn collecting_a_run_preserves_both_shared_edge_pages() {
    let heap = Allocator::new();
    let local = heap.uncached();
    let page = page_size();
    // Both ends of the middle run share a page with a live neighbor.
    let size = 65536 + 64;
    let [left, middle, right] = [(); 3].map(|_| local.malloc(Domain::Data, size));
    assert!(!left.is_null() && !middle.is_null() && !right.is_null());
    assert_eq!(middle, left.wrapping_add(size));
    assert_eq!(right, middle.wrapping_add(size));
    assert_eq!(middle.addr() % page, 64);
    assert_eq!(right.addr() % page, 128);

    // SAFETY: Each run covers size bytes. Only the middle run is freed
    // during the first collection. Its replacement must start zeroed
    // even on the two pages the kernel could never reclaim.
    unsafe {
        left.write_bytes(0x35, size);
        middle.write_bytes(0xa5, size);
        right.write_bytes(0x73, size);
        local.free(middle);
        heap.collect();
        assert_eq!(heap.statistics().returned_bytes, (65536 - page) as u64);
        let replacement = local.calloc_in(Domain::Data, 1, size);
        assert_eq!(replacement, middle);
        assert!((0..size).all(|i| replacement.add(i).read() == 0));
        assert!((0..size).all(|i| left.add(i).read() == 0x35));
        assert!((0..size).all(|i| right.add(i).read() == 0x73));
        local.free(left);
        local.free(replacement);
        local.free(right);
    }
}

#[test]
fn releasing_a_large_run_between_two_discarded_holes_preserves_live_edges() {
    let heap = Allocator::new();
    let local = heap.uncached();
    let page = page_size();
    const SIDE: usize = 65536 + 64;
    const MIDDLE: usize = 40 * 1024 * 1024 + 64;
    let [left, first, middle, last, right] =
        [SIDE, SIDE, MIDDLE, SIDE, SIDE].map(|size| local.malloc(Domain::Records, size));
    assert!(!left.is_null() && !right.is_null());
    assert_eq!(first, left.wrapping_add(SIDE));
    assert_eq!(middle, first.wrapping_add(SIDE));
    assert_eq!(last, middle.wrapping_add(MIDDLE));
    assert_eq!(right, last.wrapping_add(SIDE));

    // SAFETY: Each run is live and initialized where read. The two
    // small holes are clean when the large release merges both into
    // one range. Its edges still share pages with the live neighbors.
    unsafe {
        left.write_bytes(0x15, SIDE);
        right.write_bytes(0x31, SIDE);
        middle.write(0xf1);
        middle.add(MIDDLE - 1).write(0xf2);
        local.free(first);
        local.free(last);
        heap.collect();
        let before = heap.statistics().returned_bytes;
        local.free(middle);
        assert!(heap.statistics().returned_bytes >= before + (MIDDLE - page) as u64);
        let merged = local.malloc(Domain::Records, MIDDLE + 2 * SIDE);
        assert_eq!(merged, first);
        merged.write(0x37);
        merged.add(MIDDLE + 2 * SIDE - 1).write(0x73);
        heap.collect();
        assert!((0..SIDE).all(|i| left.add(i).read() == 0x15));
        assert!((0..SIDE).all(|i| right.add(i).read() == 0x31));
        assert_eq!(merged.read(), 0x37);
        assert_eq!(merged.add(MIDDLE + 2 * SIDE - 1).read(), 0x73);
        local.free(left);
        local.free(right);
        local.free(merged);
    }
}

#[test]
fn shrinking_an_unaligned_tail_releases_every_vacated_page() {
    let heap = Allocator::new();
    let page = page_size();
    let base = 32768;
    let steps = 8;
    // Leave one live byte of the last page, then move that boundary
    // back by exactly one page on each collection.
    let bytes = base + steps * page + 1;
    let p = heap.allocate(Domain::Data, bytes, page);
    assert!(!p.is_null());
    // SAFETY: Each successful shrink keeps the prefix live at p.
    unsafe {
        p.write_bytes(0xa5, bytes);
        for n in 1..=steps {
            let size = bytes - n * page;
            assert_eq!(heap.reallocate(Domain::Data, p, size), p);
            heap.collect();
            assert_eq!(p.add(size - 1).read(), 0xa5);
            assert_eq!(heap.statistics().returned_bytes as usize, n * page);
        }
        heap.free(p);
    }
    heap.collect();
    assert_eq!(heap.statistics().returned_bytes as usize, bytes.next_multiple_of(page));
}

#[test]
fn aligned_run_reuses_the_middle_of_a_gap() {
    const UNIT: usize = 65536;
    let heap = Allocator::new();
    let local = heap.local();
    // Establish the alignment of the gap independently of the mapping.
    // Both following allocations are too large for any leading padding.
    let first = local.allocate(Domain::General, UNIT, 4 * UNIT);
    let gap = local.malloc(Domain::General, 6 * UNIT);
    let last = local.malloc(Domain::General, 4 * UNIT);
    assert!(!first.is_null() && !gap.is_null() && !last.is_null());
    assert_eq!(first.addr() % (4 * UNIT), 0);
    assert_eq!(gap.addr(), first.addr() + UNIT);
    assert_eq!(last.addr(), gap.addr() + 6 * UNIT);
    unsafe {
        first.add(UNIT - 1).write(17);
        last.write(23);
        local.free(gap);
        heap.collect();
        let aligned = local.allocate(Domain::General, UNIT, 4 * UNIT);
        assert_eq!(aligned, gap.add(3 * UNIT));
        let left = local.malloc(Domain::General, 3 * UNIT);
        let right = local.malloc(Domain::General, 2 * UNIT);
        assert_eq!(left, gap);
        assert_eq!(right, aligned.add(UNIT));
        for p in [left, right, aligned] {
            p.write_bytes(0xfc, local.usable_size(p));
            local.free(p);
        }
        heap.collect();
        assert_eq!(first.add(UNIT - 1).read(), 17);
        assert_eq!(last.read(), 23);
        local.free(last);
        local.free(first);
    }
}

#[test]
fn burst_without_explicit_collection_returns_memory() {
    const MIB: usize = 1024 * 1024;
    // Empty slabs in all bins keep at most 256 MiB of pages between sweeps.
    const KEPT: usize = 256 * MIB;
    const BURST: usize = 288 * MIB;
    let heap = Allocator::new();
    let mut pointers = Vec::new();
    for _ in 0..BURST / 1024 {
        let p = heap.allocate(Domain::General, 1024, 1);
        assert!(!p.is_null());
        unsafe { p.write(1) };
        pointers.push(p);
    }
    for p in pointers {
        unsafe { heap.free(p) };
    }
    let slabs = heap.statistics();
    assert!(slabs.returned_bytes >= (BURST - KEPT) as u64);
    assert_eq!(slabs.slab_bytes, 0);
    assert!(slabs.cached_bytes <= KEPT);
    assert_eq!(slabs.cached_bytes as u64 + slabs.returned_bytes, BURST as u64);

    // Check an interior hole as well as a free suffix.
    let p = heap.allocate(Domain::ArrayBuffer, 40 * MIB, 1);
    let guard = heap.allocate(Domain::ArrayBuffer, 65536, 1);
    assert!(!p.is_null() && !guard.is_null());
    unsafe {
        guard.write(0x5e);
        heap.free(p);
        assert!(heap.statistics().returned_bytes >= slabs.returned_bytes + 40 * MIB as u64);
        assert_eq!(guard.read(), 0x5e);
        heap.free(guard);
    }
    assert_eq!(heap.statistics().live_bytes, 0);
    assert_eq!(heap.statistics().cached_bytes, slabs.cached_bytes);
    heap.collect();
    assert_eq!(heap.statistics().cached_bytes, 0);
}

#[test]
fn changing_size_and_partition_preserves_the_usable_prefix() {
    // AK containers can fill the entire reported capacity. Check the full
    // prefix, including the bytes past the original requested length.
    let heap = Allocator::new();
    let local = heap.local();
    let mut seed = 0x5a17_9e37_0742_b9c5u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let mut slots = vec![(std::ptr::null_mut::<u8>(), Vec::<u8>::new()); 192];
    for step in 0..12000 {
        let (p, expected) = &mut slots[next() % 192];
        let size = next() % (1 << (next() % 19));
        let partition = Domain::ALL[next() % PARTITIONS];
        unsafe {
            if !p.is_null() {
                assert_eq!(local.usable_size(*p), expected.len());
                assert_eq!(libc::memcmp(p.cast(), expected.as_ptr().cast(), expected.len()), 0);
            }
            if next() % 4 == 0 {
                local.free(*p);
                *p = std::ptr::null_mut();
                expected.clear();
                continue;
            }
            if p.is_null() {
                let align = 1 << (next() % 18);
                *p = local.allocate(partition, size, align);
                assert!(p.addr().is_multiple_of(align));
            } else {
                *p = local.reallocate(partition, *p, size);
            }
            assert!(!p.is_null());
            assert_eq!(local.domain_of(*p), partition);
            let capacity = local.usable_size(*p);
            assert!(capacity >= size.max(1));
            let prefix = expected.len().min(size);
            if prefix > 0 {
                assert_eq!(libc::memcmp(p.cast(), expected.as_ptr().cast(), prefix), 0);
            }
            let byte = (next() % 255 + 1) as u8;
            p.write_bytes(byte, capacity);
            expected.clear();
            expected.resize(capacity, byte);
        }
        if step % 251 == 0 {
            local.flush();
            heap.collect();
        }
    }
    for (p, expected) in slots {
        if !p.is_null() {
            unsafe {
                assert_eq!(libc::memcmp(p.cast(), expected.as_ptr().cast(), expected.len()), 0);
                local.free(p);
            }
        }
    }
    local.flush();
    assert_eq!(heap.statistics().live_bytes, 0);
}
