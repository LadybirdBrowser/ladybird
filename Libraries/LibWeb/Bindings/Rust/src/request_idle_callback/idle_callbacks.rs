/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The idle callbacks of a Window, https://w3c.github.io/requestidlecallback/#the-requestidlecallback-method

use core::cell::Cell;
use std::collections::{HashMap, VecDeque};

use ak::time::MonotonicTime;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};

use crate::bindings::Exception;
use crate::bindings::callback::CallbackFunction;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, report_an_exception};
use crate::bindings::promise::{TaskPriority, TaskSource, queue_a_global_task, queue_a_global_task_with_priority};
use crate::bindings::realm_data::realm_data;
use crate::html::visibility_state::VisibilityState;
use crate::html::window_or_worker_global_scope::CppWindowOrWorkerGlobalScope;
use crate::request_idle_callback::idle_deadline::IdleDeadline;

unsafe extern "C" {
    fn web_html_event_loop_did_request_idle_callback();
    fn web_html_event_loop_did_run_idle_callback();
    fn web_html_event_loop_compute_deadline() -> f64;
}

/// A callback of requestIdleCallback(), and the timer of its timeout, if it has one that is still to complete.
#[derive(Trace)]
struct IdleCallback {
    callback: CallbackFunction,
    #[gc(untraced)]
    timeout_timer_id: Option<i32>,
}

/// A list of idle callbacks, keyed by handle so that a timeout or cancelIdleCallback() finds its callback without
/// walking past every other one, and in the order they were added, so that an idle period runs them first-in first-out.
#[derive(Default, Trace)]
struct IdleCallbackList {
    callbacks: HashMap<u32, IdleCallback>,
    /// The handles in the order they were added, including those of callbacks that were taken since.
    #[gc(untraced)]
    order: VecDeque<u32>,
}

impl IdleCallbackList {
    fn is_empty(&self) -> bool {
        self.callbacks.is_empty()
    }

    fn push(&mut self, handle: u32, callback: IdleCallback) {
        if self.callbacks.insert(handle, callback).is_none() {
            self.order.push_back(handle);
        }
    }

    fn get_mut(&mut self, handle: u32) -> Option<&mut IdleCallback> {
        self.callbacks.get_mut(&handle)
    }

    fn take(&mut self, handle: u32) -> Option<IdleCallback> {
        let callback = self.callbacks.remove(&handle)?;
        // NB: The handles of taken callbacks are dropped once they outnumber those of the callbacks still in the list.
        if self.order.len() > 2 * self.callbacks.len() + 16 {
            let callbacks = &self.callbacks;
            self.order.retain(|handle| callbacks.contains_key(handle));
        }
        Some(callback)
    }

    fn take_first(&mut self) -> Option<IdleCallback> {
        while let Some(handle) = self.order.pop_front() {
            if let Some(callback) = self.callbacks.remove(&handle) {
                return Some(callback);
            }
        }
        None
    }

    fn append_all_of(&mut self, other: &mut Self) {
        while let Some(handle) = other.order.pop_front() {
            if let Some(callback) = other.callbacks.remove(&handle) {
                self.push(handle, callback);
            }
        }
    }
}

/// What a Window keeps of requestIdleCallback().
#[derive(Default, Trace)]
pub(crate) struct WindowIdleCallbacks {
    /// https://w3c.github.io/requestidlecallback/#dfn-list-of-idle-request-callbacks
    idle_request_callbacks: GcRefCell<IdleCallbackList>,
    /// https://w3c.github.io/requestidlecallback/#dfn-list-of-runnable-idle-callbacks
    runnable_idle_callbacks: GcRefCell<IdleCallbackList>,
    /// https://w3c.github.io/requestidlecallback/#dfn-idle-callback-identifier
    idle_callback_identifier: Cell<u32>,
}

static WINDOW_IDLE_CALLBACKS_CLASS: EmbedderClass<WindowIdleCallbacks> = EmbedderClass::new("WindowIdleCallbacks");

impl EmbedderValue for WindowIdleCallbacks {
    const CLASS: &'static EmbedderClass<Self> = &WINDOW_IDLE_CALLBACKS_CLASS;
}

pub(crate) type WindowIdleCallbacksRef = Gc<EmbedderCell<WindowIdleCallbacks>>;

fn idle_callbacks_if_any(vm: &Vm, window: &CppWindow) -> Option<WindowIdleCallbacksRef> {
    realm_data(vm, window.realm()).idle_callbacks.get()
}

fn idle_callbacks_of(vm: &Vm, window: &CppWindow) -> WindowIdleCallbacksRef {
    let data = realm_data(vm, window.realm());
    if let Some(idle_callbacks) = data.idle_callbacks.get() {
        return idle_callbacks;
    }
    let idle_callbacks = WINDOW_IDLE_CALLBACKS_CLASS.allocate(vm, |_| WindowIdleCallbacks::default());
    data.idle_callbacks.set(Some(idle_callbacks));
    idle_callbacks
}

fn global_scope_of(window: &CppWindow) -> CppWindowOrWorkerGlobalScope {
    CppWindowOrWorkerGlobalScope(relevant_settings_object(window.realm().global_object()))
}

/// Invokes the callback with the deadline, and reports what it throws to the console of the relevant realm of the Window.
fn invoke(vm: &Vm, window: &CppWindow, callback: &IdleCallback, deadline: Ref<IdleDeadline>) {
    if let Err(Exception::Thrown(error)) = callback.callback.invoke_detached(vm, (), (deadline,)) {
        report_an_exception(window.realm(), error.value());
    }
}

// https://w3c.github.io/requestidlecallback/#dom-window-requestidlecallback
pub(crate) fn request_idle_callback(
    vm: &Vm,
    window: &CppWindow,
    callback: CallbackFunction,
    timeout: Option<u32>,
) -> u32 {
    // 1. Let window be this Window object.
    let idle_callbacks = idle_callbacks_of(vm, window);

    // 2. Increment the window's idle callback identifier by one.
    let handle = idle_callbacks.idle_callback_identifier.get().wrapping_add(1);
    idle_callbacks.idle_callback_identifier.set(handle);

    // 3. Let handle be the current value of window's idle callback identifier.

    // 4. Push callback to the end of window's list of idle request callbacks, associated with handle.
    idle_callbacks.idle_request_callbacks.borrow_mut(vm).push(
        handle,
        IdleCallback {
            callback,
            timeout_timer_id: None,
        },
    );
    // SAFETY: This runs on the main thread, whose event loop is live.
    unsafe { web_html_event_loop_did_request_idle_callback() };

    // 5. Return handle and then continue running this algorithm asynchronously.

    // 6. If the timeout property is present in options and has a positive value:
    if let Some(timeout) = timeout
        && timeout > 0
    {
        // 1. Wait for timeout milliseconds.
        let timeout_timer_id = global_scope_of(window).run_steps_after_a_timeout(
            vm,
            u64::from(timeout),
            (window.clone(), handle),
            |vm, (window, handle)| {
                // FIXME: 2. Wait until all invocations of this algorithm, whose timeout added to their posted time
                //           occurred before this one's, have completed.
                // FIXME: 3. Optionally, wait a further user-agent defined length of time.

                // 4. Queue a task on the queue associated with the idle-task task source, which performs the invoke
                //    idle callback timeout algorithm, passing handle and window as arguments.
                // NB: A timed-out idle task has normal scheduling priority so that higher-priority work cannot keep it
                //     from running indefinitely. Its task source remains the idle-task task source as required by the
                //     specification.
                queue_a_global_task(
                    vm,
                    window.realm().global_object(),
                    TaskSource::IdleTask,
                    (window, handle),
                    |vm, (window, handle)| invoke_idle_callback_timeout(vm, &window, handle),
                );
            },
        );
        if let Some(idle_callback) = idle_callbacks.idle_request_callbacks.borrow_mut(vm).get_mut(handle) {
            idle_callback.timeout_timer_id = Some(timeout_timer_id);
        }
    }

    handle
}

// https://w3c.github.io/requestidlecallback/#dom-window-cancelidlecallback
pub(crate) fn cancel_idle_callback(vm: &Vm, window: &CppWindow, handle: u32) {
    // 1. Let window be this Window object.
    let Some(idle_callbacks) = idle_callbacks_if_any(vm, window) else {
        return;
    };

    // 2. Find the entry in either the window's list of idle request callbacks or list of runnable idle callbacks that
    //    is associated with the value handle.
    // 3. If there is such an entry, remove it from both window's list of idle request callbacks and the list of
    //    runnable idle callbacks.
    for list in [
        &idle_callbacks.idle_request_callbacks,
        &idle_callbacks.runnable_idle_callbacks,
    ] {
        let taken = list.borrow_mut(vm).take(handle);
        if let Some(timeout_timer_id) = taken.and_then(|callback| callback.timeout_timer_id) {
            global_scope_of(window).cancel_timeout_steps(timeout_timer_id);
        }
    }
}

// https://w3c.github.io/requestidlecallback/#start-an-idle-period-algorithm
fn start_an_idle_period(vm: &Vm, window: &CppWindow) {
    // 1. Optionally, if the user agent determines the idle period should be delayed, return from this algorithm.
    // NB: The requestIdleCallback spec allows user agents to delay idle periods, and explicitly calls out hidden
    //     documents as a case where throttling idle period generation is appropriate. We currently keep hidden-document
    //     idle callbacks pending until the document becomes visible.
    if matches!(window.associated_document().visibility_state(), VisibilityState::Hidden) {
        return;
    }

    let Some(idle_callbacks) = idle_callbacks_if_any(vm, window) else {
        return;
    };

    // 2. Let pending_list be window's list of idle request callbacks.
    // 3. Let run_list be window's list of runnable idle callbacks.
    // 4. Clear pending_list.
    // NB: Appending every entry of pending_list to run_list takes them out of pending_list.
    idle_callbacks
        .runnable_idle_callbacks
        .borrow_mut(vm)
        .append_all_of(&mut idle_callbacks.idle_request_callbacks.borrow_mut(vm));

    // FIXME: This might not agree with the spec, but currently we use 100% CPU if we keep queueing tasks
    if idle_callbacks.runnable_idle_callbacks.borrow().is_empty() {
        return;
    }

    // 5. Queue a task on the queue associated with the idle-task task source, which performs the steps defined in the
    //    invoke idle callbacks algorithm with window and getDeadline as parameters.
    queue_invoke_idle_callbacks(vm, window);
}

fn queue_invoke_idle_callbacks(vm: &Vm, window: &CppWindow) {
    queue_a_global_task_with_priority(
        vm,
        window.realm().global_object(),
        TaskSource::IdleTask,
        TaskPriority::Idle,
        window.clone(),
        |vm, window| invoke_idle_callbacks(vm, &window),
    );
}

// https://w3c.github.io/requestidlecallback/#invoke-idle-callbacks-algorithm
fn invoke_idle_callbacks(vm: &Vm, window: &CppWindow) {
    let idle_callbacks = idle_callbacks_of(vm, window);

    // 1. If the user-agent believes it should end the idle period early due to newly scheduled high-priority work,
    //    return from the algorithm.
    // 2. Let now be the current time.
    let now = MonotonicTime::now().to_seconds_f64() * 1000.0;

    // 3. If now is less than the result of calling getDeadline and the window's list of runnable idle callbacks is not
    //    empty:
    // SAFETY: This runs on the main thread, whose event loop is live.
    if now < unsafe { web_html_event_loop_compute_deadline() }
        && !idle_callbacks.runnable_idle_callbacks.borrow().is_empty()
    {
        // 1. Pop the top callback from window's list of runnable idle callbacks.
        let callback = idle_callbacks
            .runnable_idle_callbacks
            .borrow_mut(vm)
            .take_first()
            .expect("the list of runnable idle callbacks is not empty");
        if let Some(timeout_timer_id) = callback.timeout_timer_id {
            global_scope_of(window).cancel_timeout_steps(timeout_timer_id);
        }

        // 2. Let deadlineArg be a new IdleDeadline whose [get deadline time algorithm] is getDeadline.
        let deadline_arg = IdleDeadline::create(vm, false);

        // 3. Call callback with deadlineArg as its argument. If an uncaught runtime script error occurs, then report
        //    the exception.
        // SAFETY: This runs on the main thread, whose event loop is live.
        unsafe { web_html_event_loop_did_run_idle_callback() };
        invoke(vm, window, &callback, deadline_arg);

        // 4. If window's list of runnable idle callbacks is not empty, queue a task which performs the steps in the
        //    invoke idle callbacks algorithm with getDeadline and window as a parameters and return from this algorithm
        if !idle_callbacks.runnable_idle_callbacks.borrow().is_empty() {
            queue_invoke_idle_callbacks(vm, window);
        }
    }
}

// https://w3c.github.io/requestidlecallback/#invoke-idle-callback-timeout-algorithm
fn invoke_idle_callback_timeout(vm: &Vm, window: &CppWindow, handle: u32) {
    let idle_callbacks = idle_callbacks_of(vm, window);

    // 1. Let callback be the result of finding the entry in window's list of idle request callbacks or the list of
    //    runnable idle callbacks that is associated with the value given by the handle argument passed to the
    //    algorithm.
    let taken = idle_callbacks.idle_request_callbacks.borrow_mut(vm).take(handle);
    let taken = taken.or_else(|| idle_callbacks.runnable_idle_callbacks.borrow_mut(vm).take(handle));

    // 2. If callback is not undefined:
    let Some(callback) = taken else {
        return;
    };

    // SAFETY: This runs on the main thread, whose event loop is live.
    unsafe { web_html_event_loop_did_run_idle_callback() };

    // 2.1. Remove callback from both window's list of idle request callbacks and the list of runnable idle callbacks.
    // NB: Taking the callback from whichever list contained it above implements this step, since it can only be in one.

    // 2.2. Let now be the current time.

    // 2.3. Let deadlineArg be a new IdleDeadline. Set the get deadline time algorithm associated with deadlineArg to an
    //      algorithm returning now and set the timeout associated with deadlineArg to true.
    let deadline_arg = IdleDeadline::create(vm, true);

    // 2.4. Invoke callback with « deadlineArg » and "report".
    invoke(vm, window, &callback, deadline_arg);
}

/// Whether the Window has idle callbacks that an idle period is still to run.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_idle_callbacks(window: &LentCppCell<cpp_class::Window>) -> bool {
    let vm = window.vm();
    idle_callbacks_if_any(vm, &CppWindow::from_lent(window)).is_some_and(|idle_callbacks| {
        !idle_callbacks.idle_request_callbacks.borrow().is_empty()
            || !idle_callbacks.runnable_idle_callbacks.borrow().is_empty()
    })
}

/// Performs the start an idle period algorithm for the Window, as the event loop processing model does for each of the
/// same-loop windows.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_start_an_idle_period(window: &LentCppCell<cpp_class::Window>) {
    start_an_idle_period(window.vm(), &CppWindow::from_lent(window));
}
