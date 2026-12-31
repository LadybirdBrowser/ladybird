/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checking if unloading is canceled, for the documents that a page hosts. The Hub process runs the rest of the
//! algorithm, and has each page that hosts some of the documents run this.
//! https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::time::Duration;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{ThreadBound, Timer};
use libgc_api::ForeignCellRoot;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::document_lifecycle::steps_to_fire_beforeunload;
use super::event_loop::task::{TaskSource, queue_a_global_task, queue_a_task_without_a_document};
use super::navigable::UserNavigationInvolvement;
use super::navigation_hooks;
use super::session_history_entry::SessionHistoryEntry;
use crate::dom::document::is_fully_active;
use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::script_calls;

crate::stage::main_thread_ffi_entries!(without_host);

const TIMEOUT_MS: i64 = 15000;

/// NB: Laid out as HTML::CheckIfUnloadingIsCanceledResult.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UnloadingCheckResult {
    CanceledByBeforeUnload,
    CanceledByNavigate,
    Continue,
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_page_shows_unload_prompt(page: NonNull<c_void>) -> bool;
}

script_calls! {
    /// Calls `on_complete`, a GC::Function. Can run script.
    fn web_html_finish_unloading_check(
        on_complete: NonNull<c_void>,
        result: UnloadingCheckResult,
        unload_prompt_shown: bool,
    );
}

struct UnloadingCheck {
    page: ForeignCellRoot,
    check_id: CrossProcessId,
    final_status: Cell<UnloadingCheckResult>,
    unload_prompt_shown: Cell<bool>,
    remaining_tasks: Cell<usize>,
    /// Null once the check finished.
    on_complete: Cell<Option<ForeignCellRoot>>,
    /// Keeps the check alive until it finished, as the event loop drops the tasks of a document that goes away.
    timeout: Cell<Option<Timer>>,
}

impl UnloadingCheck {
    /// # Safety
    ///
    /// The page and the function must be live, and the call must be made on the main thread.
    unsafe fn start(
        page: NonNull<c_void>,
        check_id: CrossProcessId,
        unload_prompt_shown: bool,
        on_complete: NonNull<c_void>,
    ) -> Rc<Self> {
        // SAFETY: Guaranteed by the caller.
        let (page, on_complete) = unsafe { (ForeignCellRoot::new(page), ForeignCellRoot::new(on_complete)) };
        let check = Rc::new(Self {
            page,
            check_id,
            final_status: Cell::new(UnloadingCheckResult::Continue),
            unload_prompt_shown: Cell::new(unload_prompt_shown),
            remaining_tasks: Cell::new(0),
            on_complete: Cell::new(Some(on_complete)),
            timeout: Cell::new(None),
        });
        let kept_check = ThreadBound::new(check.clone());
        let timeout = Timer::create_single_shot(
            CoreEventLoop::current(),
            Duration::from_milliseconds(TIMEOUT_MS),
            // SAFETY: The event loop runs the callback of a timer.
            move || unsafe { kept_check.get().time_out() },
        );
        timeout.start();
        check.timeout.set(Some(timeout));
        check
    }

    /// # Safety
    ///
    /// Only the event loop can call this.
    unsafe fn time_out(&self) {
        // SAFETY: The root keeps the page alive.
        if unsafe { web_html_page_shows_unload_prompt(self.page.cell()) } {
            if let Some(timeout) = self.timeout.take() {
                timeout.restart();
                self.timeout.set(Some(timeout));
            }
            return;
        }
        ak::dbgln!("FIXME: check_if_unloading_is_canceled timed out");
        // SAFETY: Guaranteed by the caller.
        self.finish(&mut unsafe { may_run_script() }, UnloadingCheckResult::Continue);
    }

    fn fire_beforeunload(&self, main_thread: &mut MayRunScript<'_>, document: NodeRef, unload_prompt_shown: bool) {
        // 1. Let (unloadPromptShownForThisDocument, unloadPromptCanceledByThisDocument) be the result of running the
        //    steps to fire beforeunload given document and unloadPromptShown.
        let result = steps_to_fire_beforeunload(main_thread, document, unload_prompt_shown, &self.check_id);

        // 2. If unloadPromptShownForThisDocument is true, then set unloadPromptShown to true.
        if result.unload_prompt_shown {
            self.unload_prompt_shown.set(true);
        }

        // 3. If unloadPromptCanceledByThisDocument is true, then set finalStatus to "canceled-by-beforeunload".
        if result.unload_prompt_canceled {
            self.final_status.set(UnloadingCheckResult::CanceledByBeforeUnload);
        }
    }

    fn did_complete_task(&self, main_thread: &mut MayRunScript<'_>) {
        // 4. Increment completedTasks.
        self.remaining_tasks.set(self.remaining_tasks.get() - 1);

        // 8. Wait for completedTasks to be totalTasks.
        // 9. Return finalStatus.
        if self.remaining_tasks.get() == 0 {
            self.finish(main_thread, self.final_status.get());
        }
    }

    fn finish(&self, main_thread: &mut MayRunScript<'_>, result: UnloadingCheckResult) {
        if let Some(on_complete) = self.on_complete.take() {
            let _timeout = self.timeout.take();
            // SAFETY: The root keeps the function alive.
            unsafe {
                web_html_finish_unloading_check(
                    main_thread,
                    on_complete.cell(),
                    result,
                    self.unload_prompt_shown.get(),
                );
            };
        }
    }
}

/// Step 4.3.4 of checking if unloading is canceled.
fn check_traversal(
    main_thread: &mut MainThread<'_>,
    check: Rc<UnloadingCheck>,
    document: NodeRef,
    target_entry: Rc<SessionHistoryEntry>,
    user_involvement: UserNavigationInvolvement,
    needs_beforeunload: bool,
) {
    // 4. Queue a global task on the navigation and traversal task source given traversable's active window to perform
    //    the following steps:
    queue_a_global_task(
        main_thread,
        document,
        TaskSource::NavigationAndTraversal,
        move |main_thread, document| {
            // 1. If needsBeforeunload is true:
            if needs_beforeunload {
                // 1. Let (unloadPromptShownForThisDocument, unloadPromptCanceledByThisDocument) be the result of
                //    running the steps to fire beforeunload given traversable's active document and false.
                check.fire_beforeunload(main_thread, document, false);
            }

            // 2. If finalStatus is "canceled-by-beforeunload", then abort these steps.
            if check.final_status.get() == UnloadingCheckResult::CanceledByBeforeUnload {
                check.finish(main_thread, check.final_status.get());
                return;
            }

            // 3. Let navigation be traversable's active window's navigation API.
            // 4. Let navigateEventResult be the result of firing a traverse navigate event at navigation given
            //    targetEntry and userInvolvementForNavigateEvent.
            let navigate_event_result =
                (navigation_hooks::hooks(main_thread)
                    .fire_a_traverse_navigate_event
                    .get(main_thread))(document.cell(), target_entry, user_involvement, check.check_id);

            // 5. If navigateEventResult is false, then set finalStatus to "canceled-by-navigate".
            if !navigate_event_result {
                check.final_status.set(UnloadingCheckResult::CanceledByNavigate);
            }

            // 6. Set eventsFired to true.
            check.finish(main_thread, check.final_status.get());
        },
    );
}

/// Calls `on_complete`, a GC::Function, with the result of the check for a traversal to `target_entry` of the
/// traversable whose active document is `document`, which `page` hosts.
///
/// # Safety
///
/// The page, the function and the target entry must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_check_if_unloading_is_canceled_by_traversal(
    page: NonNull<c_void>,
    check_id: &CrossProcessId,
    document: EntryNode<'_>,
    target_entry: *const SessionHistoryEntry,
    user_involvement: UserNavigationInvolvement,
    needs_beforeunload: bool,
    unload_prompt_shown: bool,
    on_complete: NonNull<c_void>,
) {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let check = unsafe { UnloadingCheck::start(page, *check_id, unload_prompt_shown, on_complete) };
    // SAFETY: Guaranteed by the caller.
    let target_entry = unsafe { SessionHistoryEntry::from_raw(target_entry) };
    check_traversal(
        &mut main_thread,
        check,
        document,
        target_entry,
        user_involvement,
        needs_beforeunload,
    );
}

/// Calls `on_complete`, a GC::Function, with the result of the check of `documents`, which `page` hosts.
///
/// # Safety
///
/// The page and the function must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_check_if_unloading_is_canceled(
    page: NonNull<c_void>,
    check_id: &CrossProcessId,
    documents: ak::Span<'_, &LentNode>,
    unload_prompt_shown: bool,
    on_complete: NonNull<c_void>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    // SAFETY: Guaranteed by the caller.
    let check = unsafe { UnloadingCheck::start(page, *check_id, unload_prompt_shown, on_complete) };
    let documents = documents.as_slice();

    // 5. Let totalTasks be the size of documentsToFireBeforeunload.
    // 6. Let completedTasks be 0.
    check.remaining_tasks.set(documents.len());
    if documents.is_empty() {
        check.finish(&mut main_thread, check.final_status.get());
        return;
    }

    // 7. For each document of documentsToFireBeforeunload, queue a global task on the navigation and traversal task
    //    source given document's relevant global object to run the steps:
    for document in documents {
        let document = document.hold(&main_thread);
        let check = check.clone();
        // AD-HOC: Queue with a null document instead of queueing a global task. Tasks associated with a document are
        //         only runnable when fully active. In the async state machine, documents can become non fully-active
        //         between queue and execution time, causing the task to be permanently stuck. A null-document task is
        //         always runnable; we check validity inside.
        queue_a_task_without_a_document(
            &mut main_thread,
            document,
            TaskSource::NavigationAndTraversal,
            move |main_thread, document| {
                let has_been_destroyed = document
                    .document_core()
                    .has_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed);
                if !has_been_destroyed && is_fully_active(document) {
                    check.fire_beforeunload(main_thread, document, check.unload_prompt_shown.get());
                }
                check.did_complete_task(main_thread);
            },
        );
    }
}
