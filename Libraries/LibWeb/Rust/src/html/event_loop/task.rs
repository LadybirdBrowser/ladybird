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
use core::ptr::NonNull;

use crate::dom::node_ref::{NodeRef, RawNodeRef, RawNullableNodeRef};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;
use crate::stage::script_calls;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_allocate_unique_task_source() -> i32;
    fn web_html_deallocate_unique_task_source(task_source: i32);
    /// Queues a global task on the relevant global object of `node`, and answers the id of the task.
    ///
    /// Takes ownership of `steps` and `discard_steps`, a `Box<NodeTaskSteps>` each, where the latter may be null.
    fn web_html_queue_a_global_task(
        node: RawNodeRef,
        other: RawNullableNodeRef,
        task_source: TaskSource,
        steps: *mut c_void,
        discard_steps: *mut c_void,
    ) -> u64;

    /// Queues a task whose document is null, which passes `node` to `steps`.
    ///
    /// Takes ownership of `steps`, a `Box<NodeTaskSteps>`.
    fn web_html_queue_a_task_without_a_document(node: RawNodeRef, task_source: TaskSource, steps: *mut c_void);

    /// Runs `steps` with `document` from a deferred invocation, in the scope of the image that the document is of, if any.
    ///
    /// Takes ownership of `steps`, a `Box<NodeTaskSteps>`.
    fn web_html_defer_steps_of_document(document: RawNodeRef, steps: *mut c_void);

    /// Queues a media element task given `element`.
    ///
    /// Takes ownership of `steps`, a `Box<NodeTaskSteps>`.
    fn web_html_queue_a_media_element_task(element: RawNodeRef, retention: TaskRetention, steps: *mut c_void);
}

script_calls! {
    /// Runs `steps` with `context` while the decoded SVG document is the one whose window runs script.
    fn web_html_run_in_decoded_svg_document(
        document: *mut c_void,
        context: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// How long the event loop keeps a task whose document cannot run it.
/// NB: The values are those of Task::Retention in HTML/EventLoop/Task.h.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskRetention {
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

/// A task source that is unlike all others, a Task::Source that C++ allocates.
#[repr(transparent)]
pub struct UniqueTaskSource(i32);

impl UniqueTaskSource {
    #[expect(clippy::new_without_default, reason = "each one is another task source")]
    pub fn new() -> Self {
        // SAFETY: The function only allocates.
        Self(unsafe { web_html_allocate_unique_task_source() })
    }

    pub fn id(&self) -> i32 {
        self.0
    }
}

impl Drop for UniqueTaskSource {
    fn drop(&mut self) {
        // SAFETY: Only this holds the task source, which nothing uses after this.
        unsafe { web_html_deallocate_unique_task_source(self.0) };
    }
}

// NB: The garbage collector does not trace these, so they must not capture a cell.
type NodeTaskSteps = Box<dyn FnOnce(&mut MayRunScript<'_>, NodeRef, Option<NodeRef>)>;

fn into_raw(steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef, Option<NodeRef>) + 'static) -> *mut c_void {
    let steps: NodeTaskSteps = Box::new(steps);
    Box::into_raw(Box::new(steps)).cast()
}

fn into_raw_of_one_node(steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static) -> *mut c_void {
    into_raw(|main_thread, node, _| steps(main_thread, node))
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-an-element-task
pub(crate) fn queue_an_element_task(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // 1. Let global be element's relevant global object.
    // 2. Queue a global task given source, global, and steps.
    queue_a_global_task(main_thread, element, task_source, steps);
}

/// Queues an element task that also passes `other` to `steps`, and answers the id of the task.
/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-an-element-task
pub(crate) fn queue_an_element_task_with_another_node(
    _: &mut MainThread<'_>,
    element: NodeRef,
    other: Option<NodeRef>,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef, Option<NodeRef>) + 'static,
) -> u64 {
    // SAFETY: The nodes are live, and C++ takes the steps.
    unsafe {
        web_html_queue_a_global_task(
            element,
            other.into(),
            task_source,
            into_raw(steps),
            core::ptr::null_mut(),
        )
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
pub(crate) fn queue_a_media_element_task(
    _: &mut MainThread<'_>,
    element: NodeRef,
    retention: TaskRetention,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // SAFETY: The element is a live media element, and C++ takes the steps.
    unsafe { web_html_queue_a_media_element_task(element, retention, into_raw_of_one_node(steps)) };
}

/// Runs `steps` while `document`, the cell of a decoded SVG document, is the document whose window runs script.
///
/// # Safety
///
/// The document must be live.
pub unsafe fn run_in_decoded_svg_document(cx: impl OnMainThread, document: NonNull<c_void>, steps: impl FnOnce()) {
    // SAFETY: Guaranteed by the caller.
    unsafe { run_in_scope_of_decoded_svg_document(&mut MayRunScript::of(cx), document, |_| steps()) };
}

/// # Safety
///
/// The document must be live.
unsafe fn run_in_scope_of_decoded_svg_document<F: FnOnce(&mut MayRunScript<'_>)>(
    main_thread: &mut MayRunScript<'_>,
    document: NonNull<c_void>,
    steps: F,
) {
    unsafe extern "C" fn run_steps<F: FnOnce(&mut MayRunScript<'_>)>(context: *mut c_void) {
        // SAFETY: The context is the steps, which outlive the call.
        let steps = unsafe { &mut *context.cast::<Option<F>>() };
        // SAFETY: The function below lends C++ its token for the call.
        steps.take().expect("C++ runs the steps once")(&mut unsafe { may_run_script() });
    }
    let mut context = Some(steps);
    // SAFETY: The document is live, and the context outlives the call, which runs the steps once.
    unsafe {
        web_html_run_in_decoded_svg_document(
            main_thread,
            document.as_ptr(),
            (&raw mut context).cast(),
            run_steps::<F>,
        );
    }
}

/// Runs `steps` in the scope of the image that `document` is of, if any, as a task of the document runs.
pub(crate) fn run_in_scope_of_document(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut MayRunScript<'_>),
) {
    if document.document_core().is_decoded_svg() {
        // SAFETY: The document is live.
        unsafe {
            run_in_scope_of_decoded_svg_document(main_thread, NonNull::from(document.cell()).cast(), steps);
        }
    } else {
        steps(main_thread);
    }
}

/// Queues a global task on the relevant global object of `node`, which the task passes to `steps`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-global-task
pub(crate) fn queue_a_global_task(
    _: &mut MainThread<'_>,
    node: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // SAFETY: The node is live, and C++ takes the steps.
    unsafe {
        web_html_queue_a_global_task(
            node,
            None.into(),
            task_source,
            into_raw_of_one_node(steps),
            core::ptr::null_mut(),
        );
    }
}

/// Queues a task whose document is null, so that it runs whether or not a document is fully active, and which passes
/// `node` to `steps`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#queue-a-task
pub(crate) fn queue_a_task_without_a_document(
    _: &mut MainThread<'_>,
    node: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // SAFETY: The node is live, and C++ takes the steps.
    unsafe { web_html_queue_a_task_without_a_document(node, task_source, into_raw_of_one_node(steps)) };
}

/// Runs `steps` with `document` once the current task is done, ahead of the queued tasks.
pub(crate) fn defer_steps_of_document(
    _: &mut MainThread<'_>,
    document: NodeRef,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // SAFETY: The document is live, and C++ takes the steps.
    unsafe { web_html_defer_steps_of_document(document, into_raw_of_one_node(steps)) };
}

/// Runs `discard_steps` if the event loop drops the task.
pub(crate) fn queue_an_element_task_with_discard_steps(
    _: &mut MainThread<'_>,
    element: NodeRef,
    task_source: TaskSource,
    steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
    discard_steps: impl FnOnce(&mut MayRunScript<'_>, NodeRef) + 'static,
) {
    // SAFETY: The element is live, and C++ takes the steps.
    unsafe {
        web_html_queue_a_global_task(
            element,
            None.into(),
            task_source,
            into_raw_of_one_node(steps),
            into_raw_of_one_node(discard_steps),
        );
    }
}

/// # Safety
///
/// The nodes must be live, `steps` must be steps that web_html_queue_a_global_task() was given, which this
/// takes ownership of, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_run_node_task_steps(
    node: EntryNode<'_>,
    other: RawNullableNodeRef,
    steps: *mut c_void,
) {
    let (mut main_thread, node) = node.enter_to_run_script();
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { Box::from_raw(steps.cast::<NodeTaskSteps>()) };
    steps(&mut main_thread, node, other.into());
}

/// # Safety
///
/// `steps` must be steps that web_html_queue_a_global_task() was given, which this takes ownership of.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_drop_node_task_steps(steps: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(steps.cast::<NodeTaskSteps>()) });
}
