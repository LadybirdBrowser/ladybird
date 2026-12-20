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
