/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The host hooks of asynchronous atomic waits, which schedule the jobs of Atomics.waitAsync() on the event loop of
//! the agent.

use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use libjs_rust::api::{AsyncWaitHostHooks, AsyncWaitQueue, Gc, Object, Realm, Vm, wrappable_of};

use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{TaskSource, pending_steps, queue_a_global_task, run_pending_steps};

unsafe extern "C" {
    fn web_html_async_wait_post_to_event_loop(
        event_loop: *mut c_void,
        context: *mut c_void,
        run: unsafe extern "C" fn(*mut c_void),
        release: unsafe extern "C" fn(*mut c_void),
    );
    fn web_html_async_wait_destroy_event_loop(event_loop: *mut c_void);
    fn web_html_async_wait_run_steps_after_a_timeout(
        global: *mut c_void,
        milliseconds: i32,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    ) -> i32;
    fn web_html_async_wait_cancel_timeout(global: *mut c_void, timer: i32);
}

/// Has the VM schedule its asynchronous atomic waits on the event loop of its agent, which `event_loop` refers to
/// from any thread.
///
/// # Safety
///
/// `event_loop` must be the weak reference to the event loop of the VM's thread that LibWeb made for these hooks,
/// which the hooks then own.
pub(crate) unsafe fn install_async_wait_hooks(vm: &Vm, event_loop: NonNull<c_void>) {
    let hooks = AsyncWaitHostHooks {
        data: event_loop.as_ptr(),
        wake,
        destroy,
        enqueue_resolution,
        schedule_timeout,
        cancel_timeout,
    };
    // SAFETY: LibWeb's weak reference to the event loop can be used from any thread, and the realms that the hooks
    //         queue jobs for are kept alive by the jobs.
    unsafe { vm.set_async_wait_hooks(hooks) };
}

unsafe fn wake(event_loop: *mut c_void, queue: AsyncWaitQueue) {
    unsafe extern "C" fn dispatch(queue: *mut c_void) {
        // SAFETY: LibWeb runs this on the thread of the event loop, with the reference that wake() posted, which it
        //         releases afterwards.
        let queue = ManuallyDrop::new(unsafe { AsyncWaitQueue::from_raw(queue) });
        queue.dispatch();
    }
    unsafe extern "C" fn release(queue: *mut c_void) {
        // SAFETY: LibWeb releases the reference that wake() posted once, whether it ran or not.
        drop(unsafe { AsyncWaitQueue::from_raw(queue) });
    }
    // SAFETY: The event loop reference is the one that the hooks own.
    unsafe { web_html_async_wait_post_to_event_loop(event_loop, queue.into_raw().cast_mut(), dispatch, release) };
}

unsafe fn destroy(event_loop: *mut c_void) {
    // SAFETY: The hooks own the event loop reference, and no hook runs any more.
    unsafe { web_html_async_wait_destroy_event_loop(event_loop) };
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuegenericjob
fn enqueue_resolution(vm: &Vm, id: u64, realm: Gc<Realm>) {
    // 1. Let global be realm's global object.
    let global = realm.global_object();
    // 2. Queue a global task on the JavaScript engine task source given global to perform job().
    queue_a_global_task(
        vm,
        global,
        TaskSource::JavaScriptEngine,
        (realm, id),
        |vm, (realm, id)| {
            with_temporary_execution_context(realm, || vm.resolve_async_wait(id));
        },
    );
}

// https://html.spec.whatwg.org/multipage/webappapis.html#hostenqueuetimeoutjob
fn schedule_timeout(vm: &Vm, id: u64, realm: Gc<Realm>, milliseconds: f64) -> i32 {
    // 1. Let global be realm's global object.
    let global = realm.global_object();
    // 2. Let timeoutStep be an algorithm step which queues a global task on the JavaScript engine task source given
    //    global to perform job().
    let timeout_step = pending_steps(vm, (realm, id), |vm, (realm, id)| {
        vm.async_wait_timer_fired(id);
        queue_a_global_task(
            vm,
            realm.global_object(),
            TaskSource::JavaScriptEngine,
            (realm, id),
            |vm, (realm, id)| {
                with_temporary_execution_context(realm, || vm.timeout_async_wait(id));
            },
        );
    });
    // AD-HOC: The timer interface takes signed 32-bit milliseconds. Round up fractional waits, and split longer
    //         waits into chunks; the runtime checks the deadline before timing out the waiter.
    let delay = milliseconds.ceil().min(f64::from(i32::MAX)) as i32;
    // 3. Run steps after a timeout given global, "JavaScript", milliseconds, and timeoutStep.
    // SAFETY: The global object of a realm of LibWeb wraps its global scope, and LibWeb keeps the steps alive until
    //         the timeout completes.
    unsafe {
        web_html_async_wait_run_steps_after_a_timeout(global_scope(global), delay, timeout_step, run_pending_steps)
    }
}

fn cancel_timeout(_vm: &Vm, realm: Gc<Realm>, timer: i32) {
    // SAFETY: The global object of a realm of LibWeb wraps its global scope.
    unsafe { web_html_async_wait_cancel_timeout(global_scope(realm.global_object()), timer) };
}

/// The cell of the global scope, a Window, a WorkerGlobalScope or a WorkletGlobalScope, that the global object of a
/// realm wraps.
fn global_scope(global: Gc<Object>) -> *mut c_void {
    wrappable_of(&global)
        .expect("the global object of a realm of LibWeb wraps its global scope")
        .as_ptr()
}
