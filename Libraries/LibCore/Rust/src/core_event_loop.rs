/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::event_loop_handle::{
    EventLoop, EventLoopHandle, EventLoopTask, current_thread, rust_thread_locals_are_destroyed,
};
use ak::time::Duration;
use core::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::thread::ThreadId;

// The structure and functions of LibCore/EventLoopFFI.h.

#[repr(C)]
struct CppWeakEventLoopReference {
    opaque: [u8; 0],
}

#[repr(C)]
struct CppEventLoop {
    opaque: [u8; 0],
}

#[repr(C)]
struct FfiEventLoopTask {
    context: *mut c_void,
    run: unsafe extern "C" fn(context: *mut c_void),
    destroy_context: unsafe extern "C" fn(context: *mut c_void),
}

unsafe extern "C" {
    fn ladybird_core_event_loop_reference_to_current() -> *mut CppWeakEventLoopReference;
    fn ladybird_core_event_loop_reference_release(event_loop: *mut CppWeakEventLoopReference);
    fn ladybird_core_event_loop_post(event_loop: *mut CppWeakEventLoopReference, task: FfiEventLoopTask) -> bool;
    fn ladybird_core_event_loop_post_after(
        event_loop: *mut CppWeakEventLoopReference,
        delay_in_milliseconds: i64,
        task: FfiEventLoopTask,
    ) -> bool;
    fn ladybird_core_event_loop_create_for_current_thread() -> *mut CppEventLoop;
    fn ladybird_core_event_loop_destroy(event_loop: *mut CppEventLoop);
    fn ladybird_core_event_loop_pump(event_loop: *mut CppEventLoop) -> usize;
}

// A panic that would unwind out of these aborts the process.
unsafe extern "C" fn run_task(context: *mut c_void) {
    // SAFETY: The context is the task that task_to_ffi() boxed, which lives until destroy_task() is called.
    let task = unsafe { (*context.cast::<Option<EventLoopTask>>()).take() };
    task.unwrap()();
}

unsafe extern "C" fn destroy_task(context: *mut c_void) {
    // SAFETY: C++ calls this once, after it ran the task or decided never to.
    let task = unsafe { Box::from_raw(context.cast::<Option<EventLoopTask>>()) };
    // Dropping what the task holds may need the thread to identify itself, which it no longer can.
    if rust_thread_locals_are_destroyed() {
        std::mem::forget(task);
        return;
    }
    drop(task);
}

fn task_to_ffi(task: EventLoopTask) -> FfiEventLoopTask {
    FfiEventLoopTask {
        context: Box::into_raw(Box::new(Some(task))).cast(),
        run: run_task,
        destroy_context: destroy_task,
    }
}

// Posts to the Core::EventLoop of a thread. A task that is posted after the loop is gone is dropped without running.
pub struct CoreEventLoop {
    reference: NonNull<CppWeakEventLoopReference>,
    thread: ThreadId,
}

// SAFETY: The reference is atomically counted, and C++ lets any thread post through it.
unsafe impl Send for CoreEventLoop {}
// SAFETY: As above.
unsafe impl Sync for CoreEventLoop {}

impl CoreEventLoop {
    // The event loop of the calling thread, which must have one. Each call makes a handle that is_same_event_loop()
    // tells apart from the others, so a thread keeps one and clones it.
    pub fn current() -> EventLoopHandle {
        // SAFETY: The function returns one reference, which this takes.
        let reference = unsafe { ladybird_core_event_loop_reference_to_current() };
        EventLoopHandle::new(Arc::new(CoreEventLoop {
            reference: NonNull::new(reference).unwrap(),
            thread: current_thread().unwrap(),
        }))
    }
}

impl Drop for CoreEventLoop {
    fn drop(&mut self) {
        // SAFETY: This gives back the one reference that it holds.
        unsafe { ladybird_core_event_loop_reference_release(self.reference.as_ptr()) };
    }
}

impl EventLoop for CoreEventLoop {
    fn post(&self, task: EventLoopTask) -> bool {
        // SAFETY: `self` holds one count of the reference until Drop, and C++ takes ownership of the task.
        unsafe { ladybird_core_event_loop_post(self.reference.as_ptr(), task_to_ffi(task)) }
    }

    fn post_after(&self, delay: Duration, task: EventLoopTask) {
        // The loop's timers count whole milliseconds, and the task must not run before the delay has passed.
        let delay_in_milliseconds = delay.to_ceiled_milliseconds().max(0);
        // SAFETY: `self` holds one count of the reference until Drop, and C++ takes ownership of the task.
        unsafe {
            ladybird_core_event_loop_post_after(self.reference.as_ptr(), delay_in_milliseconds, task_to_ffi(task));
        }
    }

    fn thread(&self) -> ThreadId {
        self.thread
    }
}

// A Core::EventLoop for the thread that creates this, which must not have one already. It is for a thread that C++
// made no event loop for, such as that of a unit test.
pub struct OwnedCoreEventLoop {
    event_loop: NonNull<CppEventLoop>,
    handle: EventLoopHandle,
}

impl OwnedCoreEventLoop {
    pub fn create() -> Self {
        // SAFETY: The function returns an event loop that this owns.
        let event_loop = unsafe { ladybird_core_event_loop_create_for_current_thread() };
        Self {
            event_loop: NonNull::new(event_loop).unwrap(),
            handle: CoreEventLoop::current(),
        }
    }

    pub fn handle(&self) -> EventLoopHandle {
        self.handle.clone()
    }

    // Runs what is ready to run, and returns how many events that was.
    pub fn pump(&self) -> usize {
        // SAFETY: `self` owns the event loop until Drop, and this is its thread, as the type is not Send.
        unsafe { ladybird_core_event_loop_pump(self.event_loop.as_ptr()) }
    }
}

impl Drop for OwnedCoreEventLoop {
    fn drop(&mut self) {
        // SAFETY: This owns the event loop.
        unsafe { ladybird_core_event_loop_destroy(self.event_loop.as_ptr()) };
    }
}
