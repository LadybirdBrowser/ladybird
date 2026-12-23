/*
 * Copyright (c) 2021-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tasks, https://html.spec.whatwg.org/multipage/webappapis.html#concept-task
//!
//! C++ keeps the event loop and its task queues, see HTML/EventLoop/Task.cpp.

use core::ffi::c_void;

use crate::dom::node::NodeCell;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// Takes ownership of `steps` and `discard_steps`, a `Box<ElementTaskSteps>` each, where the latter may be null.
    fn web_html_queue_an_element_task(
        element: RawNodeRef,
        task_source: TaskSource,
        steps: *mut c_void,
        discard_steps: *mut c_void,
    );
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#generic-task-sources
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSource {
    DOMManipulation = 1,
    Networking = 3,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#embed-task-source
    Embed = 30,
}

// NB: The garbage collector does not trace these, so they must not capture a cell.
type ElementTaskSteps = Box<dyn FnOnce(&mut MainThread<'_>, NodeRef)>;

fn into_raw(steps: ElementTaskSteps) -> *mut c_void {
    Box::into_raw(Box::new(steps)).cast()
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-an-element-task
pub(crate) fn queue_an_element_task(
    _: &mut MainThread<'_>,
    element: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // SAFETY: The element is live, and C++ takes the steps.
    unsafe {
        web_html_queue_an_element_task(element, task_source, into_raw(Box::new(steps)), core::ptr::null_mut());
    }
}

/// Runs `discard_steps` if the event loop drops the task.
pub(crate) fn queue_an_element_task_with_discard_steps(
    _: &mut MainThread<'_>,
    element: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
    discard_steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // SAFETY: The element is live, and C++ takes the steps.
    unsafe {
        web_html_queue_an_element_task(
            element,
            task_source,
            into_raw(Box::new(steps)),
            into_raw(Box::new(discard_steps)),
        );
    }
}

/// # Safety
///
/// `element` must be a live element, `steps` must be steps that web_html_queue_an_element_task() was given, which this
/// takes ownership of, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_element_task_steps(element: &NodeCell, steps: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { Box::from_raw(steps.cast::<ElementTaskSteps>()) };
    steps(&mut main_thread, element);
}

/// # Safety
///
/// `steps` must be steps that web_html_queue_an_element_task() was given, which this takes ownership of.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_drop_element_task_steps(steps: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(steps.cast::<ElementTaskSteps>()) });
}
