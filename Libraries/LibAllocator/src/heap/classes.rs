/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A size class describes the stride of slots in one kind of slab.
//! Each domain has its own bins. Requests without a suitable class go
//! to the coalescing allocator.

use crate::PARTITIONS;

pub(super) const CLASSES: usize = 40;
pub(super) const LIMIT: usize = 1024;
pub(super) const COUNT: usize = PARTITIONS * CLASSES;
// Threads can take slots from separate bins so that they neither wait for
// one another nor share cache lines in a slab. Bin `shard * COUNT + i`
// holds class i for its shard.
// NB: Each shard holds partly filled slabs of its own, which costs a process
//     with many threads tens of megabytes. Thread caches keep most requests
//     away from the bins, and locks are cheap enough outside Windows for all
//     threads to share one shard.
pub(super) const BIN_SHARDS: usize = if cfg!(windows) { 8 } else { 1 };
pub(super) const BINS: usize = BIN_SHARDS * COUNT;
// Runs have no thread cache, so every request takes a lock. Threads that
// compute styles in parallel wait for each other without shards here.
pub(super) const RUN_SHARDS: usize = if cfg!(windows) { 8 } else { 4 };
pub(super) const SHARDS: usize = if BIN_SHARDS > RUN_SHARDS {
    BIN_SHARDS
} else {
    RUN_SHARDS
};

pub(super) const SIZES: [usize; CLASSES] = {
    let mut sizes = [LIMIT; CLASSES];
    let mut i = 0;
    // Eight classes per doubling above 128 bytes in every partition.
    let mut bytes = 8;
    while bytes <= LIMIT {
        sizes[i] = bytes;
        i += 1;
        bytes += if bytes < 128 {
            8
        } else if bytes < 256 {
            16
        } else if bytes < 512 {
            32
        } else {
            64
        };
    }
    assert!(i == CLASSES && CLASSES < u8::MAX as usize);
    sizes
};

// Entry n is the class for slots of n * 8 + 1 to (n + 1) * 8 bytes.
static BY_SIZE: [u8; LIMIT / 8] = {
    let mut table = [0; LIMIT / 8];
    let mut first = 0;
    let mut i = 0;
    while i < CLASSES {
        let size = SIZES[i];
        while first < size / 8 {
            table[first] = i as u8;
            first += 1;
        }
        i += 1;
    }
    table
};

#[inline]
pub(super) fn index(partition: usize, bytes: usize, alignment: usize) -> Option<usize> {
    debug_assert!(alignment.is_power_of_two());
    const _: () = assert!(LIMIT.is_power_of_two());
    // This is one less than the size rounded up to the alignment. It lies
    // outside the table if the size or the alignment exceeds the limit.
    // Both the alignment and the step between size classes are powers
    // of two. Rounding up to a class preserves the requested alignment.
    let last_byte = bytes.saturating_sub(1) | (alignment - 1);
    let class = *BY_SIZE.get(last_byte / 8)?;
    Some(partition * CLASSES + class as usize)
}

// The index of a bin within its shard, for the thread cache's stacks.
#[inline]
pub(super) const fn index_in_shard(bin: usize) -> usize {
    if BIN_SHARDS == 1 { bin } else { bin % COUNT }
}

#[inline]
pub(super) const fn size(bin: usize) -> usize {
    SIZES[bin % CLASSES]
}

#[test]
fn size_table_preserves_domain_capacity_and_alignment() {
    for domain in crate::Domain::ALL {
        assert_eq!(index(domain as usize, LIMIT + 1, 8), None);
        assert_eq!(index(domain as usize, usize::MAX, 8), None);
        for bytes in 0..=LIMIT {
            let i = index(domain as usize, bytes, 8).unwrap();
            assert!(i < COUNT);
            assert_eq!(i / CLASSES, domain as usize);
            let stride = size(i);
            assert!(stride >= bytes.max(1));
            assert!(stride.is_multiple_of(8));
            assert!(i.is_multiple_of(CLASSES) || size(i - 1) < bytes);
            assert!(stride <= bytes.max(8).next_power_of_two());
            if bytes >= 256 || bytes.is_multiple_of(16) && bytes != 0 {
                assert!(stride.is_multiple_of(16));
            }
            assert_eq!(index(domain as usize, stride, 8), Some(i));
        }
    }
}

#[test]
fn rounding_does_not_weaken_an_explicit_alignment() {
    let mut alignment = 1;
    while alignment <= 16384 {
        for bytes in 0..=LIMIT {
            if alignment > LIMIT {
                assert_eq!(index(0, bytes, alignment), None);
                continue;
            }
            let i = index(0, bytes, alignment).unwrap();
            assert!(size(i) >= bytes);
            assert!(size(i).is_multiple_of(alignment));
        }
        alignment *= 2;
    }
}
