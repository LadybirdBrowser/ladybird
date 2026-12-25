/*
 * Copyright (c) 2021-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Tasks, https://html.spec.whatwg.org/multipage/webappapis.html#concept-task
//!
//! C++ keeps the event loop and its task queues, see HTML/EventLoop/Task.cpp.

use crate::dom::entry_node::EntryNode;
use core::ffi::c_void;

use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::stage::MainThread;

unsafe extern "C" {
    /// Queues a global task on the relevant global object of `node`.
    ///
    /// Takes ownership of `steps` and `discard_steps`, a `Box<NodeTaskSteps>` each, where the latter may be null.
    fn web_html_queue_a_global_task(
        node: RawNodeRef,
        task_source: TaskSource,
        steps: *mut c_void,
        discard_steps: *mut c_void,
    );

    /// Queues a task whose document is null, which passes `node` to `steps`.
    ///
    /// Takes ownership of `steps`, a `Box<NodeTaskSteps>`.
    fn web_html_queue_a_task_without_a_document(node: RawNodeRef, task_source: TaskSource, steps: *mut c_void);

    /// Queues a media element task given `element`.
    ///
    /// Takes ownership of `steps`, a `Box<NodeTaskSteps>`.
    fn web_html_queue_a_media_element_task(element: RawNodeRef, retention: TaskRetention, steps: *mut c_void);
}

/// How long the event loop keeps a task whose document cannot run it.
/// NB: The values are those of Task::Retention in HTML/EventLoop/Task.h.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskRetention {
    DroppedWithDocument,
    KeptUntilRunnable,
    KeptUntilNodeDocumentIsFullyActive,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#generic-task-sources
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSource {
    DOMManipulation = 1,
    UserInteraction = 2,
    Networking = 3,
    NavigationAndTraversal = 12,
    /// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#embed-task-source
    Embed = 30,
}

// NB: The garbage collector does not trace these, so they must not capture a cell.
type NodeTaskSteps = Box<dyn FnOnce(&mut MainThread<'_>, NodeRef)>;

fn into_raw(steps: NodeTaskSteps) -> *mut c_void {
    Box::into_raw(Box::new(steps)).cast()
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-an-element-task
pub(crate) fn queue_an_element_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // 1. Let global be element's relevant global object.
    // 2. Queue a global task given source, global, and steps.
    queue_a_global_task(main_thread, element, task_source, steps);
}

/// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
pub(crate) fn queue_a_media_element_task(
    _: &mut MainThread<'_>,
    element: NodeRef,
    retention: TaskRetention,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // SAFETY: The element is a live media element, and C++ takes the steps.
    unsafe { web_html_queue_a_media_element_task(element, retention, into_raw(Box::new(steps))) };
}

/// Queues a global task on the relevant global object of `node`, which the task passes to `steps`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-global-task
pub(crate) fn queue_a_global_task(
    _: &mut MainThread<'_>,
    node: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // SAFETY: The node is live, and C++ takes the steps.
    unsafe {
        web_html_queue_a_global_task(node, task_source, into_raw(Box::new(steps)), core::ptr::null_mut());
    }
}

/// Queues a task whose document is null, so that it runs whether or not a document is fully active, and which passes
/// `node` to `steps`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-task
pub(crate) fn queue_a_task_without_a_document(
    _: &mut MainThread<'_>,
    node: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MainThread<'_>, NodeRef) + 'static,
) {
    // SAFETY: The node is live, and C++ takes the steps.
    unsafe { web_html_queue_a_task_without_a_document(node, task_source, into_raw(Box::new(steps))) };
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
        web_html_queue_a_global_task(
            element,
            task_source,
            into_raw(Box::new(steps)),
            into_raw(Box::new(discard_steps)),
        );
    }
}

/// # Safety
///
/// `node` must be a live node, `steps` must be steps that web_html_queue_a_global_task() was given, which this
/// takes ownership of, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_node_task_steps(node: EntryNode<'_>, steps: *mut c_void) {
    let (mut main_thread, node) = node.enter();
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { Box::from_raw(steps.cast::<NodeTaskSteps>()) };
    steps(&mut main_thread, node);
}

/// # Safety
///
/// `steps` must be steps that web_html_queue_a_global_task() was given, which this takes ownership of.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_drop_node_task_steps(steps: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(steps.cast::<NodeTaskSteps>()) });
}
