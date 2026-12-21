/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(unix)]

mod measurements;
mod trace;

#[path = "../../../Libraries/RustDemangle.rs"]
mod rust_demangle;
#[path = "../../../Libraries/RustPanic.rs"]
mod rust_panic;

use std::ffi::{CStr, OsStr, c_char, c_void};
use std::fs::File;
use std::io::{self, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::ptr::null_mut;
use std::time::Instant;
use trace::{Operation, Request};

pub const REPLAY_PARTITION_COUNT: u8 = 13;
const _: () = assert!(liballocator::PARTITIONS == REPLAY_PARTITION_COUNT as usize);

unsafe extern "C" {
    fn replay_allocate(partition: u8, size: usize, alignment: usize) -> *mut c_void;
    fn replay_calloc(partition: u8, size: usize) -> *mut c_void;
    fn replay_reallocate(partition: u8, pointer: *mut c_void, size: usize) -> *mut c_void;
    fn replay_free(pointer: *mut c_void);
    fn replay_collect(force: bool);
}

// Slots own all live AK allocations, including any that survive the trace.
// The reader and the slot table itself use Rust's system allocator.
struct Slots(Vec<*mut c_void>);

impl Drop for Slots {
    fn drop(&mut self) {
        for &pointer in &self.0 {
            if !pointer.is_null() {
                // SAFETY: Each occupied slot owns exactly one live allocation.
                unsafe { replay_free(pointer) };
            }
        }
    }
}

impl Slots {
    fn perform(&mut self, request: Request, page_size: usize) -> io::Result<()> {
        if let Operation::Collect { force } = request.operation {
            // SAFETY: Collection acts on the calling thread and takes no pointers.
            unsafe { replay_collect(force) };
            return Ok(());
        }
        let slot = &mut self.0[request.slot as usize];
        let size = request.size;
        let partition = request.partition as u8;

        // SAFETY: Validation bounds the partition and alignment and assigns
        // a unique slot to each lifetime. Realloc consumes the previous
        // pointer only on success. Never pass a zero size to realloc as
        // some allocators free the pointer and return null in that case.
        let pointer = unsafe {
            match request.operation {
                Operation::Allocate => replay_allocate(partition, size, 0),
                Operation::Aligned { log2_alignment } => replay_allocate(partition, size, 1 << log2_alignment),
                Operation::Calloc => replay_calloc(partition, size),
                Operation::Reallocate => replay_reallocate(partition, *slot, size.max(1)),
                Operation::Free => {
                    replay_free(*slot);
                    *slot = null_mut();
                    return Ok(());
                }
                Operation::Collect { .. } => unreachable!(),
            }
        };
        if pointer.is_null() {
            return Err(io::Error::other("allocation failed during replay"));
        }
        *slot = pointer;

        // A trace has no access information. Write one byte on every page
        // of the request so the OS has to back it with physical memory.
        let mut offset = 0;
        while offset < size {
            // SAFETY: This byte is within the newly allocated request.
            unsafe { pointer.cast::<u8>().add(offset).write_volatile(1) };
            offset += page_size - (pointer.addr() + offset) % page_size;
        }
        Ok(())
    }
}

fn usage() -> io::Result<libc::rusage> {
    // SAFETY: getrusage initializes the result on success.
    unsafe {
        let mut usage = std::mem::MaybeUninit::uninit();
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(usage.assume_init())
    }
}

fn microseconds(time: libc::timeval) -> i128 {
    i128::from(time.tv_sec) * 1_000_000 + i128::from(time.tv_usec)
}

fn run(mode: &[u8], path: &OsStr) -> io::Result<()> {
    if !matches!(mode, b"inspect" | b"time" | b"footprint" | b"fragmentation") {
        return Err(io::Error::other("unknown replay mode"));
    }
    let input = BufReader::new(File::open(path)?);
    let mut requests = Vec::new();
    let summary = trace::read(input, |request| {
        if mode != b"inspect" {
            requests.push(request);
        }
    })?;
    println!(
        "{} operations, {} failed requests, {} cross-thread frees",
        summary.operations, summary.failures, summary.remote_frees
    );
    if let Some(count) = summary.rust_requests {
        println!("{count} Rust requests succeeded");
    }
    println!(
        "{} peak live allocations, {} peak requested bytes, {} bytes still live",
        summary.slots, summary.peak_bytes, summary.live_bytes
    );
    let (Some(first), Some(last)) = (requests.first(), requests.last()) else {
        return Ok(());
    };
    println!(
        "{} ns between first and last replayed requests",
        last.time_ns - first.time_ns
    );

    // SAFETY: sysconf takes a constant parameter and no pointers.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return Err(io::Error::other("cannot determine page size"));
    }
    // Populate the pointer table before counting page faults and RSS.
    let mut slots = Slots((0..summary.slots).map(|_| std::hint::black_box(null_mut())).collect());
    let page_size = page_size as usize;
    println!("{page_size} bytes per page");
    if mode == b"fragmentation" {
        return measurements::fragmentation(&requests, summary.end_ns, &mut slots, page_size);
    }
    if mode == b"footprint" {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return measurements::footprint(&requests, summary.end_ns, &mut slots, page_size);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Err(io::Error::other("footprint requires Linux or macOS"));
    }
    let before = usage()?;
    let start = Instant::now();
    for &request in &requests {
        slots.perform(request, page_size)?;
    }
    let elapsed = start.elapsed();
    let after = usage()?;
    println!(
        "{} ns elapsed, {} us user, {} us kernel, {} minor faults, {} major faults",
        elapsed.as_nanos(),
        microseconds(after.ru_utime) - microseconds(before.ru_utime),
        microseconds(after.ru_stime) - microseconds(before.ru_stime),
        after.ru_minflt - before.ru_minflt,
        after.ru_majflt - before.ru_majflt
    );
    Ok(())
}

/// # Safety
///
/// Both arguments must point to NUL-terminated strings for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn replay_allocations(mode: *const c_char, path: *const c_char) -> i32 {
    // SAFETY: main passes strings from argv.
    let mode = unsafe { CStr::from_ptr(mode) }.to_bytes();
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    match run(mode, OsStr::from_bytes(path)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("allocation-replay: {error}");
            1
        }
    }
}
