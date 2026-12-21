/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Windows ends the other threads of a process wherever they are and then
//! runs the destructors of DLLs. One that frees memory must not wait for a
//! heap lock that a dead thread holds.

#![cfg(all(windows, ladybird_native_heap, feature = "std"))]

use liballocator::Global;
use std::alloc::{GlobalAlloc, Layout};
use std::process::Command;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

unsafe extern "system" {
    fn ExitProcess(code: u32) -> !;
}

const THREADS: usize = 8;
const BLOCKS: usize = 4096;
const EXIT_CODE: i32 = 7;
static OWNED: [AtomicPtr<u8>; BLOCKS] = [const { AtomicPtr::new(null_mut()) }; BLOCKS];

fn layout(i: usize) -> Layout {
    Layout::from_size_align(16 + i * 37 % 4000, 8).unwrap()
}

// The loader calls this last, as it does the entry points of DLLs.
unsafe extern "system" fn on_exit(_: *mut u8, reason: u32, _: *mut u8) {
    const DLL_PROCESS_DETACH: u32 = 0;
    if reason != DLL_PROCESS_DETACH {
        return;
    }
    for (i, block) in OWNED.iter().enumerate() {
        let p = block.swap(null_mut(), Ordering::Relaxed);
        if !p.is_null() {
            // SAFETY: The array owned this block. Allocations must also work.
            unsafe {
                Global.dealloc(p, layout(i));
                let q = Global.alloc(layout(i));
                q.write(1);
                Global.dealloc(q, layout(i));
            }
        }
    }
}

#[used]
#[unsafe(link_section = ".CRT$XLB")]
static ON_EXIT: unsafe extern "system" fn(*mut u8, u32, *mut u8) = on_exit;

#[test]
fn a_process_exits_while_its_threads_use_the_heap() {
    const VARIABLE: &str = "LIBALLOCATOR_TEST_EXIT";
    if std::env::var_os(VARIABLE).is_some() {
        exit_while_threads_use_the_heap();
    }
    for _ in 0..20 {
        let status = Command::new(std::env::current_exe().unwrap())
            .env(VARIABLE, "1")
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(EXIT_CODE));
    }
}

fn exit_while_threads_use_the_heap() -> ! {
    static READY: AtomicUsize = AtomicUsize::new(0);
    for thread in 0..THREADS {
        std::thread::spawn(move || {
            for i in (thread..BLOCKS).step_by(THREADS) {
                // SAFETY: The layout is not empty.
                OWNED[i].store(unsafe { Global.alloc(layout(i)) }, Ordering::Relaxed);
            }
            let run_batch = |k| {
                // SAFETY: Each block is freed once with its own layout.
                unsafe {
                    let blocks: [*mut u8; 64] = core::array::from_fn(|i| Global.alloc(layout(k + i * 7)));
                    for (i, p) in blocks.into_iter().enumerate() {
                        Global.dealloc(p, layout(k + i * 7));
                    }
                }
            };
            run_batch(thread);
            READY.fetch_add(1, Ordering::Release);
            let mut k = thread;
            loop {
                k = (k + 1) % 100_000;
                run_batch(k);
            }
        });
    }
    while READY.load(Ordering::Acquire) != THREADS {
        std::thread::yield_now();
    }
    // SAFETY: Ends the process.
    unsafe { ExitProcess(EXIT_CODE as u32) }
}
