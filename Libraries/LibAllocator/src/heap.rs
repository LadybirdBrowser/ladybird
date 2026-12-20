/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A separately owned heap. The address range of every payload determines
//! its allocation domain for the lifetime of the heap. Allocation failure
//! never transfers a request to another heap or another domain.

mod bins;
mod classes;
mod os;
mod runs;

use core::cell::UnsafeCell;
use core::ptr::{self, null_mut};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::{Domain, PARTITIONS};

// All regions in a heap shrink together. Once published, this layout is
// immutable, including when a region is exhausted or its pages discarded.
#[derive(Clone, Copy)]
struct Layout {
    slab_stride: usize,
}

impl Layout {
    // At least one usable slab and one slab containing the guard page.
    const MIN: Self = Self {
        slab_stride: 2 * bins::SLAB_SIZE,
    };
    const MAX: Self = Self { slab_stride: 1 << 30 };

    const fn run_stride(self) -> usize {
        4 * self.slab_stride
    }

    const fn slab_bytes(self) -> usize {
        PARTITIONS * self.slab_stride
    }

    const fn data_offset(self) -> usize {
        size_of::<Shared>() + bins::metadata_size(self)
    }

    fn length(self) -> usize {
        // Slab tags use the low bits of the address to locate the live
        // mark. Allow for aligning data even on a 4 KiB host.
        let payload = self.slab_bytes() + PARTITIONS * self.run_stride();
        (self.data_offset() + bins::SLAB_SIZE + payload + runs::metadata_size(self)).next_multiple_of(bins::SLAB_SIZE)
    }

    fn reserve(mut self) -> Option<(*mut u8, Self)> {
        while self.slab_stride >= Self::MIN.slab_stride {
            let length = self.length();
            let base = os::map(length);
            if !base.is_null() {
                // In a constrained address space, leave seven eighths for
                // other mappings such as GC regions and parser work areas.
                // Bound the temporary probe to twice the largest heap.
                if os::can_reserve((7 * length).min(2 * Self::MAX.length())) {
                    return Some((base, self));
                }
                // SAFETY: Nothing in this reservation has been published.
                unsafe { os::unmap(base, length) };
            }
            self.slab_stride /= 2;
        }
        None
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Statistics {
    /// Usable bytes in allocations held by clients.
    pub live_bytes: usize,
    /// Capacity of slabs in use plus live coalescing runs.
    pub slab_bytes: usize,
    /// Thread-held slots and unused payload retained for reuse.
    pub cached_bytes: usize,
    /// Cumulative successful discard advice, including repeated use of a page.
    pub returned_bytes: u64,
}

// Locks in the shared mapping start zeroed and cannot allocate on first use.
// Only a slab bin may nest a second lock, for its own pool.
#[repr(align(64))]
struct Lock<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: Only the thread holding the lock can access the value.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        struct Guard<'a>(&'a AtomicBool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        while self.held.swap(true, Ordering::Acquire) {
            let mut spins = 0;
            while self.held.load(Ordering::Relaxed) {
                if spins < 64 {
                    core::hint::spin_loop();
                    spins += 1;
                } else {
                    // A collection on this bin may be in the kernel.
                    unsafe {
                        libc::sched_yield();
                    }
                }
            }
        }
        let _guard = Guard(&self.held);
        // SAFETY: Exclusively held until the guard drops.
        f(unsafe { &mut *self.value.get() })
    }
}

// Every field accepts zero initialization. The payload and side metadata
// follow this object in a single demand-paged virtual address reservation.
struct Shared {
    data: *mut u8,
    layout: Layout,
    page: usize,
    bins: [Lock<bins::Bin>; classes::COUNT],
    pools: [Lock<bins::Pool>; PARTITIONS],
    runs: [Lock<runs::Runs>; PARTITIONS],
}

impl Shared {
    fn bin<R>(&self, index: usize, f: impl FnOnce(&mut bins::Bin, &bins::Region) -> R) -> R {
        // SAFETY: The reservation lives as long as self, and we only
        // access slab metadata while holding the corresponding bin lock.
        let region = unsafe { bins::Region::new(self, index) };
        self.bins[index].with(|b| f(b, &region))
    }

    fn runs<R>(&self, partition: usize, f: impl FnOnce(&mut runs::Runs, &runs::Region) -> R) -> R {
        // SAFETY: The run regions follow the slabs in this reservation.
        // Each is exclusively accessed under its partition lock.
        let region = unsafe { runs::Region::new(self, partition) };
        self.runs[partition].with(|runs| f(runs, &region))
    }
}

/// An independent heap. It owns all allocations until freed or until
/// this instance is dropped. It cannot access the process global heap.
/// Safe Rust code should use typed owners instead of raw allocations.
pub struct Allocator {
    state: AtomicPtr<Shared>,
    initialization: Lock<()>,
}

impl Default for Allocator {
    fn default() -> Self {
        Self::new()
    }
}

impl Allocator {
    pub const fn new() -> Self {
        Self {
            state: AtomicPtr::new(null_mut()),
            initialization: Lock {
                held: AtomicBool::new(false),
                value: UnsafeCell::new(()),
            },
        }
    }

    #[inline]
    fn initialized(&self) -> Option<&Shared> {
        // SAFETY: A published state lives until the heap drops.
        unsafe { self.state.load(Ordering::Acquire).as_ref() }
    }

    #[inline]
    fn state(&self) -> Option<&Shared> {
        self.initialized().or_else(|| self.initialize(Layout::MAX))
    }

    #[cold]
    fn initialize(&self, layout: Layout) -> Option<&Shared> {
        // Racing reservations would compete for the same address space
        // and could cause a smaller heap to win even on an idle process.
        self.initialization.with(|_| {
            if let Some(state) = self.initialized() {
                return Some(state);
            }
            let page = os::page_size();
            if !matches!(page, 4096 | 16384) {
                return None;
            }
            let (base, layout) = layout.reserve()?;
            let state = base.cast::<Shared>();
            // SAFETY: Anonymous pages are zeroed, aligned, and private until
            // this state's publication. Keep the original mapping provenance.
            unsafe {
                let data = base
                    .add(layout.data_offset())
                    .map_addr(|a| a.next_multiple_of(bins::SLAB_SIZE));
                // Separate the side metadata and every pair of payload
                // regions with an inaccessible OS page. A failed protection
                // request invalidates the entire unpublished heap.
                let ends = (0..=PARTITIONS)
                    .map(|i| i * layout.slab_stride)
                    .chain((1..=PARTITIONS).map(|i| layout.slab_bytes() + i * layout.run_stride()));
                for end in ends {
                    if !os::guard(data.add(end).sub(page), page) {
                        os::unmap(base, layout.length());
                        return None;
                    }
                }
                os::set_dumpable(base, layout.length(), false);
                os::set_dumpable(base, size_of::<Shared>().next_multiple_of(page), true);
                (*state).data = data;
                (*state).layout = layout;
                (*state).page = page;
                self.state.store(state, Ordering::Release);
                Some(&*state)
            }
        })
    }

    /// Identify the reserved domain containing an address. This is safe
    /// for interior pointers such as a reference to a hash table entry.
    /// No memory at the address is read. A reserved address is not proof
    /// of an allocation, its extent, or liveness.
    pub fn reserved_domain(&self, address: *const u8) -> Option<Domain> {
        let state = self.initialized()?;
        let offset = address.addr().wrapping_sub(state.data.addr());
        let index = if offset < state.layout.slab_bytes() {
            offset / state.layout.slab_stride
        } else {
            (offset - state.layout.slab_bytes()) / state.layout.run_stride()
        };
        Domain::ALL.get(index).copied()
    }
}

impl Drop for Allocator {
    fn drop(&mut self) {
        let state = *self.state.get_mut();
        if state.is_null() {
            return;
        }
        // SAFETY: All local handles borrow this instance. We are its last user.
        unsafe {
            os::unmap(state.cast(), (*state).layout.length());
        }
    }
}

#[cfg(test)]
mod tests;
