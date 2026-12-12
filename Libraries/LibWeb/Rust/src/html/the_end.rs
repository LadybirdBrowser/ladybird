/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps the user agent runs once it stops parsing a document, https://html.spec.whatwg.org/multipage/parsing.html#the-end
//!
//! These keep the state of the steps that spin the event loop, and run the steps in the order the spec gives. C++ runs
//! each operation on the Document that a step names, through the functions below.
//!
//! Many steps run script: executing a deferred script, and the event handlers for readystatechange, DOMContentLoaded,
//! load and pageshow. Such a script can call document.open(), which cancels the state, or run "the end" again. So the
//! state is shared: the Document keeps one reference to it while it is its parser end state, and the steps running for
//! it keep another for as long as they run. Every field is a `Cell`, and nothing borrows the state across a call into
//! C++.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;
use std::sync::LazyLock;

use libgc_api::Visitor;
use libgc_api::capi::GCVisitor;

use crate::dom::dispatch;
use crate::dom::dispatch::EVENT_INIT_BUBBLES;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::html::parser::HtmlParser;
use crate::html::script;
use crate::stage::MainThread;

/// A C++ HTML::HTMLParser, or null for none.
type ParserHost = *mut c_void;

/// The phases of the steps that spin the event loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// Step 5.
    WaitingForDeferredScripts,
    /// Step 6, whose task advances the state once it has run.
    WaitingForDOMContentLoaded,
    /// Step 7.
    WaitingForASAPScripts,
    /// Step 8.
    WaitingForLoadEventDelay,
    /// Step 9 has queued its task.
    Completed,
    Cancelled,
}

/// What C++ answers about the Document, see web_html_the_end_query().
/// NB: Laid out as C++'s TheEndQuery.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Query {
    IsFullyActive,
    AnythingIsDelayingTheLoadEvent,
    ForceLoadAtTop,
    HasPendingTextDirectives,
    PendingTextDirectiveScrollAllowed,
    HasTextFragmentRanges,
}

crate::stage::main_thread_ffi_entries!(without_host);

/// The interned string "DOMContentLoaded", which is too long to be a short string. Only the main thread reads it.
static DOM_CONTENT_LOADED: LazyLock<ak::Utf16FlyString> =
    LazyLock::new(|| ak::Utf16FlyString::from_utf8("DOMContentLoaded"));

/// The operations C++ runs on the Document, see web_html_the_end_run().
/// NB: Laid out as C++'s TheEndOperation.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Operation {
    UpdateReadinessToInteractive,
    UpdateReadinessToComplete,
    DiscardSpeculativePreloads,
    UpdateLayoutIfContainerIsRendered,
    ScrollToTheFragment,
    ScrollToTheFragmentAllowingTextDirectiveScroll,
    SetDOMContentLoadedEventStartTime,
    LogDOMContentLoadedStatsEvent,
    SetDOMContentLoadedEventEndTime,
    ReleaseServiceWorkerJobs,
    EnableClientMessageQueue,
    InvokeWebDriverBiDiDOMContentLoaded,
    SetReadyForPostLoadTasks,
    DetachParser,
    SetLoadEventStartTime,
    LogLoadStatsEvent,
    FireLoadEventAtWindow,
    ClearPendingTextDirectives,
    ScrollToTheElementFragmentAgainIfNothingScrolledSince,
    InvokeWebDriverBiDiLoadComplete,
    ClearDuringLoadingNavigationId,
    SetLoadEventEndTime,
    SetPageShowing,
    FirePageshow,
    CompletelyFinishLoading,
    QueueNavigationTimingEntry,
    RunThePrintingSteps,
}

/// The tasks the steps queue, see web_html_the_end_queue_task().
/// NB: Laid out as C++'s TheEndTask.
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Task {
    /// The task of step 6.
    FireDOMContentLoaded,
    /// The task of step 9.
    CompleteLoading,
}

unsafe extern "C" {
    /// The Document's parser end state, or null.
    fn web_html_the_end_document_state(document: &NodeCell) -> *const c_void;
    /// Sets the Document's parser end state to `state`, which takes over a reference, or to none if it is null, and
    /// releases the reference to the one it had.
    fn web_html_the_end_set_document_state(document: &NodeCell, state: *const c_void);
    /// The Document's parser, and in `*parser_generation`, the generation that changes whenever a parser is associated
    /// with it.
    fn web_html_the_end_document_parser(document: &NodeCell, parser_generation: &mut u64) -> ParserHost;
    fn web_html_the_end_query(document: &NodeCell, query: Query) -> bool;
    /// NB: Can run script.
    fn web_html_the_end_run(document: &NodeCell, operation: Operation);
    /// The element that is the indicated part of the Document, or null.
    fn web_html_the_end_indicated_element(document: &NodeCell) -> Option<NonNull<NodeCell>>;
    /// Fires an event named load at the svg element `svg`. NB: Runs script.
    fn web_html_the_end_fire_load_event_at_svg_element(svg: &NodeCell);
    /// Runs rust_html_the_end_finish_loading() with `state` while something delays the load event of the Document.
    fn web_html_the_end_finish_loading_while_delaying_the_load_event(document: &NodeCell, state: *const c_void);
    /// Queues a global task on the DOM manipulation task source given the Document's relevant global object, which runs
    /// rust_html_the_end_run_task() with `timer` and `task`, and keeps `timer` alive until then.
    fn web_html_the_end_queue_task(document: &NodeCell, timer: NonNull<c_void>, task: Task);
    /// Runs rust_html_the_end_run_progress_check() with `timer` from a deferred invocation, and keeps `timer` alive
    /// until then.
    fn web_html_the_end_defer_progress_check(document: &NodeCell, timer: NonNull<c_void>);
    /// Starts a timer that runs rust_html_the_end_timed_out() once the steps have taken too long.
    fn web_html_the_end_start_timeout(document: &NodeCell) -> NonNull<c_void>;
    fn web_html_the_end_stop_timeout(timer: NonNull<c_void>);
    fn web_html_parser_perform_pre_progress_microtask_checkpoint();
}

/// The state of the steps of "the end" that spin the event loop, steps 5 to 11, which a Document keeps as its parser
/// end state.
pub struct EndState {
    phase: Cell<Phase>,
    /// Whether a progress check is deferred.
    check_pending: Cell<bool>,
    /// The element that is the indicated part of the Document, which is scrolled to once the Document has no style
    /// sheet that is blocking scripts.
    fragment_target_awaiting_style_sheets: Cell<Option<NonNull<NodeCell>>>,
    /// The parser that stopped parsing the Document, or null if the user agent acts as if it had.
    parser: ParserHost,
    parser_generation: u64,
    /// The Platform::Timer that reports the steps as stuck. NB: It also tells this state apart from the others, which
    ///     tasks and deferred invocations name it by. They keep it alive, so no other state can have it meanwhile.
    timeout: NonNull<c_void>,
}

fn query(document: &NodeCell, query: Query) -> bool {
    // SAFETY: The document is live.
    unsafe { web_html_the_end_query(document, query) }
}

fn run(document: &NodeCell, operation: Operation) {
    // SAFETY: The document is live.
    unsafe { web_html_the_end_run(document, operation) }
}

/// Whether `flag` of `document` is set.
fn has_loading_flag(document: &NodeCell, flag: DocumentLoadingFlag) -> bool {
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell_unchecked(NonNull::from(document)) };
    document.document_core().has_loading_flag(flag)
}

fn has_browsing_context(document: &NodeCell) -> bool {
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell_unchecked(NonNull::from(document)) };
    document.document_core().has_browsing_context()
}

/// https://html.spec.whatwg.org/multipage/dom.html#update-the-current-document-readiness
/// NB: Can run script.
pub(crate) fn update_the_current_document_readiness(document: &NodeCell, readiness: DocumentReadyState) {
    run(
        document,
        match readiness {
            DocumentReadyState::Loading => unreachable!("only document.open() makes a document load again"),
            DocumentReadyState::Interactive => Operation::UpdateReadinessToInteractive,
            DocumentReadyState::Complete => Operation::UpdateReadinessToComplete,
        },
    );
}

/// Discards the fetches the speculative HTML parser of the Document's parser started.
pub(crate) fn discard_speculative_preloads(document: &NodeCell) {
    run(document, Operation::DiscardSpeculativePreloads);
}

/// Lets the service worker jobs of the Document run, which wait for it to dispatch DOMContentLoaded.
pub(crate) fn release_service_worker_jobs(document: &NodeCell) {
    run(document, Operation::ReleaseServiceWorkerJobs);
}

/// Fires load at each svg element in the shadow-including tree of `document`, each one after the svg elements inside
/// it, until a listener replaces the document's parser, which changes its generation from `generation`.
fn fire_load_event_at_svg_elements(document: &NodeCell, generation: u64) {
    // NB: A shadow root comes first among its host's children, and is followed by the host's own children.
    let first_child = |node: NodeRef| node.shadow_root().or_else(|| node.first_child());
    let shadow_root_host = |node: NodeRef| match node.is_shadow_root() {
        true => node.host(),
        false => None,
    };
    let next_sibling = |node: NodeRef| match shadow_root_host(node) {
        Some(host) => host.first_child(),
        None => node.next_sibling(),
    };
    let parent = |node: NodeRef| shadow_root_host(node).or_else(|| node.parent());

    // SAFETY: The document is live, and its caller keeps it alive.
    let document = unsafe { NodeRef::from_cell_unchecked(NonNull::from(document)) };
    // SAFETY: "The end" runs on the main thread.
    unsafe {
        with_rooted_node_list(|svg_elements| {
            let mut node = document;
            while let Some(child) = first_child(node) {
                node = child;
            }
            while node != document {
                if node.class_id() == NodeClassId::SVGSVGElement {
                    svg_elements.push(node);
                }
                match next_sibling(node) {
                    Some(sibling) => {
                        node = sibling;
                        while let Some(child) = first_child(node) {
                            node = child;
                        }
                    }
                    None => node = parent(node).expect("a node below the document has a parent"),
                }
            }
            for index in 0..svg_elements.len() {
                if parser_generation(document.cell()) != generation {
                    return;
                }
                // NB: A load listener can take an svg element out of the document, or the document out of its browsing
                //     context.
                let svg = svg_elements.get(index);
                if svg.document() != document || !svg.is_connected() || !document.document_core().has_browsing_context()
                {
                    continue;
                }
                web_html_the_end_fire_load_event_at_svg_element(svg.cell());
            }
        });
    }
}

fn parser_generation(document: &NodeCell) -> u64 {
    let mut generation = 0;
    // SAFETY: The document is live.
    unsafe { web_html_the_end_document_parser(document, &mut generation) };
    generation
}

fn parser_was_replaced(document: &NodeCell, parser: ParserHost, generation: u64) -> bool {
    let mut current_generation = 0;
    // SAFETY: The document is live.
    let current_parser = unsafe { web_html_the_end_document_parser(document, &mut current_generation) };
    current_generation != generation || current_parser != parser
}

fn scroll_to_the_pending_text_directive(document: &NodeCell) {
    if query(document, Query::PendingTextDirectiveScrollAllowed) {
        run(document, Operation::ScrollToTheFragmentAllowingTextDirectiveScroll);
    } else {
        run(document, Operation::ScrollToTheFragment);
    }
}

/// The Document's parser end state if it is the one with the timer `timeout`, which the caller then keeps a reference
/// to.
fn state_with_timeout(document: &NodeCell, timeout: NonNull<c_void>) -> Option<Rc<EndState>> {
    // SAFETY: The document is live.
    let state = unsafe { web_html_the_end_document_state(document) }.cast::<EndState>();
    if state.is_null() {
        return None;
    }
    // SAFETY: The Document keeps a reference to its state, which this adds another to.
    let state = unsafe {
        Rc::increment_strong_count(state);
        Rc::from_raw(state)
    };
    (state.timeout == timeout).then_some(state)
}

impl EndState {
    fn is_cancelled(&self) -> bool {
        self.phase.get() == Phase::Cancelled
    }

    fn cancel(&self) {
        self.phase.set(Phase::Cancelled);
        // SAFETY: The state keeps the timer alive.
        unsafe { web_html_the_end_stop_timeout(self.timeout) };
    }

    fn schedule_progress_check(&self, document: &NodeCell) {
        if matches!(self.phase.get(), Phase::Completed | Phase::Cancelled) {
            return;
        }
        if self.check_pending.replace(true) {
            return;
        }
        // SAFETY: The document is live.
        unsafe { web_html_the_end_defer_progress_check(document, self.timeout) };
    }

    fn check_progress(&self, document: &NodeCell) {
        if self.is_cancelled() {
            return;
        }

        // AD-HOC: Bail out if the document is no longer fully active (e.g. navigated away from).
        if !query(document, Query::IsFullyActive) {
            self.complete(document);
            return;
        }

        // SAFETY: The document is live, and the steps run on the main thread.
        let (mut main_thread, document_ref) = unsafe { main_thread_and_node(document) };

        if let Some(target) = self.fragment_target_awaiting_style_sheets.get()
            && !script::has_a_style_sheet_that_is_blocking_scripts(document_ref)
        {
            self.fragment_target_awaiting_style_sheets.set(None);
            // SAFETY: The document is live.
            if unsafe { web_html_the_end_indicated_element(document) } == Some(target) {
                run(document, Operation::ScrollToTheFragment);
                if self.is_cancelled() {
                    return;
                }
            }
        }

        match self.phase.get() {
            Phase::WaitingForDeferredScripts => {
                // 5. While the list of scripts that will execute when the document has finished parsing is not empty:
                while let Some(first_script) = script::first_script_to_execute_when_parsing_has_finished(document_ref) {
                    // 1. Spin the event loop until the first script in the list of scripts that will execute when the
                    //    document has finished parsing has its "ready to be parser-executed" flag set and the parser's
                    //    Document has no style sheet that is blocking scripts.
                    if !script::is_ready_to_be_parser_executed(&mut main_thread, first_script)
                        || script::has_a_style_sheet_that_is_blocking_scripts(document_ref)
                    {
                        return;
                    }

                    // 2. Execute the first script in the list of scripts that will execute when the document has
                    //    finished parsing.
                    script::execute_script(&mut main_thread, first_script);

                    // INTEROP: The script may have called document.open(), cancelling this parser's completion and
                    //          clearing its list of deferred scripts. Blink, WebKit, and Gecko detach or terminate the
                    //          old parser here.
                    if self.is_cancelled() {
                        return;
                    }

                    // 3. Remove the first script element from the list of scripts that will execute when the document
                    //    has finished parsing (i.e. shift out the first entry in the list).
                    script::remove_first_script_to_execute_when_parsing_has_finished(document_ref);
                }

                self.advance_to_dom_content_loaded_phase(document);
            }
            Phase::WaitingForDOMContentLoaded => {
                // NB: The task queued by advance_to_dom_content_loaded_phase() advances the state once it has run.
            }
            Phase::WaitingForASAPScripts | Phase::WaitingForLoadEventDelay | Phase::Completed => {
                if self.phase.get() == Phase::WaitingForASAPScripts {
                    // 7. Spin the event loop until the set of scripts that will execute as soon as possible and the
                    //    list of scripts that will execute in order as soon as possible are empty.
                    if script::has_scripts_to_execute_as_soon_as_possible(document_ref) {
                        return;
                    }

                    self.phase.set(Phase::WaitingForLoadEventDelay);

                    // AD-HOC: Update layout on entering this phase so the fetches that layout starts do not wait for
                    //         other delays.
                    run(document, Operation::UpdateLayoutIfContainerIsRendered);
                }

                if self.phase.get() == Phase::WaitingForLoadEventDelay {
                    // 8. Spin the event loop until there is nothing that delays the load event in the Document.
                    if query(document, Query::AnythingIsDelayingTheLoadEvent) {
                        return;
                    }
                }

                self.complete(document);
            }
            Phase::Cancelled => {}
        }
    }

    fn advance_to_dom_content_loaded_phase(&self, document: &NodeCell) {
        // AD-HOC: We need to scroll to the fragment on page load somewhere.
        // But a script that ran in step 5 above may have scrolled the page already,
        // so only do this if there is an actual fragment to avoid resetting the scroll position unexpectedly.
        // Spec bug: https://github.com/whatwg/html/issues/10914
        // https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
        // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
        if !query(document, Query::ForceLoadAtTop) {
            if query(document, Query::HasPendingTextDirectives) {
                scroll_to_the_pending_text_directive(document);
            } else {
                // SAFETY: The document is live.
                let indicated_element = unsafe { web_html_the_end_indicated_element(document) };
                if let Some(indicated_element) = indicated_element {
                    // SAFETY: The document is live, and the steps run on the main thread.
                    let (_, document_ref) = unsafe { main_thread_and_node(document) };
                    if script::has_a_style_sheet_that_is_blocking_scripts(document_ref) {
                        self.fragment_target_awaiting_style_sheets.set(Some(indicated_element));
                    } else {
                        run(document, Operation::ScrollToTheFragment);
                    }
                }
            }
        }

        self.phase.set(Phase::WaitingForDOMContentLoaded);

        // 6. Queue a global task on the DOM manipulation task source given the Document's relevant global object to
        //    run the following substeps:
        // SAFETY: The document is live.
        unsafe { web_html_the_end_queue_task(document, self.timeout, Task::FireDOMContentLoaded) };
    }

    // NB: The substeps of the task of step 6.
    fn fire_dom_content_loaded(&self, main_thread: &mut MainThread<'_>, document: &NodeCell) {
        if self.phase.get() != Phase::WaitingForDOMContentLoaded {
            return;
        }

        // 1. Set the Document's load timing info's DOM content loaded event start time to the current high resolution
        //    time given the Document's relevant global object.
        run(document, Operation::SetDOMContentLoadedEventStartTime);

        run(document, Operation::LogDOMContentLoadedStatsEvent);

        // 2. Fire an event named DOMContentLoaded at the Document object, with its bubbles attribute initialized to
        //    true.
        // SAFETY: The document is live.
        let document_ref = unsafe { NodeRef::from_cell(document, main_thread) };
        dispatch::fire_an_event(
            main_thread,
            document_ref,
            DOM_CONTENT_LOADED.raw_identity(),
            EVENT_INIT_BUBBLES,
        );

        // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
        // If the document has no parser, or its parser has stopped parsing, then:
        // AD-HOC: Retain unmatched directives through the rest of the loading lifecycle. A load handler or
        //         load-delaying resource can make additional searchable content available, and the load-completion
        //         pass below performs the final search.
        if query(document, Query::HasPendingTextDirectives) && !query(document, Query::ForceLoadAtTop) {
            scroll_to_the_pending_text_directive(document);
        }

        // 3. Set the Document's load timing info's DOM content loaded event end time to the current high resolution
        //    time given the Document's relevant global object.
        run(document, Operation::SetDOMContentLoadedEventEndTime);

        // NB: Run Job delays the service worker jobs that the document scheduled before this.
        release_service_worker_jobs(document);

        // 4. Enable the client message queue of the ServiceWorkerContainer object whose associated service worker
        //    client is the Document object's relevant settings object.
        // AD-HOC: Not for an initial about:blank document, whose window and client a navigation can reuse. The
        //         document that replaces it enables the queue.
        //         https://github.com/w3c/ServiceWorker/issues/1091
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            run(document, Operation::EnableClientMessageQueue);
        }

        // 5. Invoke WebDriver BiDi DOM content loaded with the Document's browsing context, and a new WebDriver BiDi
        //    navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi,
        //    status is "pending", and url is the Document object's URL.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            run(document, Operation::InvokeWebDriverBiDiDOMContentLoaded);
        }

        // NB: Only advance the state after this task has run, so that anything the DOMContentLoaded event handlers did
        //     (e.g. starting loads that delay the load event) is visible to the remaining phases. This matches steps 7
        //     and 8, whose "spin the event loop" continuations resume in a new task queued after the DOMContentLoaded
        //     task, per https://html.spec.whatwg.org/multipage/webappapis.html#spin-the-event-loop.
        if self.phase.get() == Phase::WaitingForDOMContentLoaded {
            self.phase.set(Phase::WaitingForASAPScripts);
            self.schedule_progress_check(document);
        }
    }

    fn complete(&self, document: &NodeCell) {
        self.phase.set(Phase::Completed);

        // 9. Queue a global task on the DOM manipulation task source given the Document's relevant global object to run
        //    the following steps:
        // SAFETY: The document is live.
        unsafe { web_html_the_end_queue_task(document, self.timeout, Task::CompleteLoading) };

        // NB: Step 11 (the Document is now ready for post-load tasks) runs inside the task queued above; see there.
    }

    // NB: The steps of the task of step 9.
    fn complete_loading(&self, document: &NodeCell) {
        if self.phase.get() != Phase::Completed {
            return;
        }
        // document.open() can replace the parser after this completion task
        // was queued but before it gets a chance to run. Do not let the old
        // parser mark the replacement document ready for post-load tasks.
        if parser_was_replaced(document, self.parser, self.parser_generation) {
            return;
        }
        // NB: Step 8 can stop spinning and queue this task before an already-queued task reopens a descendant document.
        //     Recheck its condition here and resume waiting using the same parser end state.
        // INTEROP: Blink and WebKit recheck descendant completeness at their final load-completion gate. Gecko's
        //          document loader likewise remains busy while a child loader is waiting to complete.
        // NB: A task that ran since step 8 can have given an element an image that starting layout fetches, and that
        //     fetch has to delay the load event too.
        // AD-HOC: Update layout first so font loads selected by text shaping can delay the load event.
        // INTEROP: Gecko also flushes layout before firing the load event — so lazily-started font loads hold it back.
        if query(document, Query::IsFullyActive) {
            run(document, Operation::UpdateLayoutIfContainerIsRendered);
        }
        if query(document, Query::IsFullyActive) && query(document, Query::AnythingIsDelayingTheLoadEvent) {
            self.phase.set(Phase::WaitingForLoadEventDelay);
            self.schedule_progress_check(document);
            return;
        }

        // SAFETY: The state keeps the timer alive.
        unsafe { web_html_the_end_stop_timeout(self.timeout) };
        // SAFETY: The document is live.
        unsafe { web_html_the_end_set_document_state(document, core::ptr::null()) };

        // Becoming ready reports this document's state to a container in another process, so delay the load event
        // first, until the load event handlers below have started any resources of their own.
        // SAFETY: The document is live, and the caller keeps the state alive.
        unsafe {
            web_html_the_end_finish_loading_while_delaying_the_load_event(document, core::ptr::from_ref(self).cast());
        }
    }

    // NB: The steps of the task of step 9 that run while the load event is delayed.
    fn finish_loading(&self, document: &NodeCell) {
        let (parser, generation) = (self.parser, self.parser_generation);

        // 11. The Document is now ready for post-load tasks.
        // NB: The spec sets this synchronously after queueing this task, and relies on "spin the event loop"
        //     continuations being queued tasks to keep an ancestor document's load event behind this document's own
        //     load event and its container's load event. Our parser end state machine checks its progress from
        //     deferred invocations, which run ahead of queued tasks, so flip readiness inside this task instead;
        //     an ancestor then cannot complete until this task (and everything it queues) is already in the queue.
        //     WebKit and Blink time their equivalent flag the same way.
        run(document, Operation::SetReadyForPostLoadTasks);

        // 1. Update the current document readiness to "complete".
        update_the_current_document_readiness(document, DocumentReadyState::Complete);

        // INTEROP: Step 1 can run a readystatechange event handler which calls document.open(), so recheck after it
        //          returns.
        if parser_was_replaced(document, parser, generation) {
            return;
        }

        // AD-HOC: We need to wait until the document ready state is complete before detaching the parser, otherwise the
        //         DOM complete time will not be set correctly.
        if !parser.is_null() {
            run(document, Operation::DetachParser);
        }

        // 2. If the Document object's browsing context is null, then abort these steps.
        if !has_browsing_context(document) {
            return;
        }

        // AD-HOC: Give the document a styled, laid-out state before load listeners run. Style and
        //         layout otherwise wait for the next rendering update, and a load handler that
        //         changes style would fold its change into the document's very first style pass,
        //         where a transition it expects to start has no before-change style to start from.
        run(document, Operation::UpdateLayoutIfContainerIsRendered);

        // 3. Let window be the Document's relevant global object.
        // NB: C++ finds the window for each operation below that takes it.

        // AD-HOC: https://svgwg.org/svg2-draft/interact.html#LoadEvent
        //         "Note that due to it's relationship with Window the load event on 'svg' elements is only dispatched
        //         when all resources in the document have been completely loaded."
        //         The HTML spec has no step for it, so fire it here, at each svg element the document has, the
        //         innermost first, right before the window's, whose timing starts after them.
        fire_load_event_at_svg_elements(document, generation);
        if parser_generation(document) != generation {
            return;
        }

        // 4. Set the Document's load timing info's load event start time to the current high resolution time given
        //    window.
        run(document, Operation::SetLoadEventStartTime);

        run(document, Operation::LogLoadStatsEvent);

        // 5. Fire an event named load at window, with legacy target override flag set.
        run(document, Operation::FireLoadEventAtWindow);

        // INTEROP: A load event handler can call document.open(), which associates a replacement parser after the old
        //          parser was detached above. Do not let this completion continue into the replacement document.
        if parser_generation(document) != generation {
            return;
        }

        // AD-HOC: Perform the final lifecycle-driven text-fragment search after all
        //         load-event-delaying resources have settled and the load event has run. This also
        //         observes content added by a load handler and corrects layout shifts in the absence of
        //         CSS scroll anchoring.
        // https://drafts.csswg.org/css-scroll-anchoring/
        if query(document, Query::HasPendingTextDirectives) {
            let scrolling_blocked_in_new_document = query(document, Query::ForceLoadAtTop);
            if !scrolling_blocked_in_new_document {
                scroll_to_the_pending_text_directive(document);
            }

            let text_fragment_was_found = query(document, Query::HasTextFragmentRanges);

            // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
            // 1. If pending text directives is not null, then:
            // 1. Set pending text directives to null.
            run(document, Operation::ClearPendingTextDirectives);

            if !scrolling_blocked_in_new_document
                && (!text_fragment_was_found || !query(document, Query::PendingTextDirectiveScrollAllowed))
            {
                // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
                // If a UA chooses not to scroll automatically, it must scroll a fallback element-id
                // into view, if provided, regardless of whether a text fragment was matched.
                run(document, Operation::ScrollToTheFragment);
            }
        }

        if !query(document, Query::ForceLoadAtTop) {
            run(
                document,
                Operation::ScrollToTheElementFragmentAgainIfNothingScrolledSince,
            );
        }

        // 6. Invoke WebDriver BiDi load complete with the Document's browsing context, and a new WebDriver BiDi
        //    navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi,
        //    status is "complete", and url is the Document object's URL.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            run(document, Operation::InvokeWebDriverBiDiLoadComplete);
        }

        // 7. Set the Document object's during-loading navigation ID for WebDriver BiDi to null.
        run(document, Operation::ClearDuringLoadingNavigationId);

        // 8. Set the Document's load timing info's load event end time to the current high resolution time given
        //    window.
        run(document, Operation::SetLoadEventEndTime);

        // 9. Assert: Document's page showing is false.
        assert!(!has_loading_flag(document, DocumentLoadingFlag::PageShowing));

        // 10. Set the Document's page showing to true.
        run(document, Operation::SetPageShowing);

        // 11. Fire a page transition event named pageshow at window with false.
        run(document, Operation::FirePageshow);

        // INTEROP: Step 11 can run a pageshow event handler which calls document.open(). As with the load event above,
        //          do not let this completion continue into the replacement document contents.
        if parser_generation(document) != generation {
            return;
        }

        // 12. Completely finish loading the Document.
        run(document, Operation::CompletelyFinishLoading);

        // 13. Queue the navigation timing entry for the Document.
        run(document, Operation::QueueNavigationTimingEntry);

        // 10. If the Document's print when loaded flag is set, then run the printing steps.
        // NB: This runs inside the task queued above, like step 11; see there.
        if has_loading_flag(document, DocumentLoadingFlag::PrintWhenLoaded) {
            run(document, Operation::RunThePrintingSteps);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#the-end
/// NB: Runs for the parser that stopped parsing `document`, or for none if the user agent acts as if it had stopped
///     parsing it, with the generation of the Document's parser from when that happened.
fn the_end(document: &NodeCell, parser: Option<&HtmlParser>, parser_generation: u64) {
    // Once the user agent stops parsing the document, the user agent must run the following steps:

    // The entirety of "the end" should be a no-op for HTML fragment parsers. Fragment parsing does not complete its
    // context document, dispatch document or Window events, or process the context document's script queues. Moreover,
    // the unconditional "spin the event loop" invocations perform a microtask checkpoint, causing things to happen out
    // of order. For example, YouTube sets the innerHTML of a <template> element in the constructor of the ytd-app custom
    // element _before_ setting up class attributes. Since custom elements use microtasks to run callbacks, this causes
    // custom element callbacks that rely on attributes setup by the constructor to run before the attributes are set up,
    // causing unhandled exceptions.
    // We can avoid these issues and also avoid doing unnecessary work by simply skipping "the end" for HTML fragment
    // parsers.
    // See the message of the commit that added this for more details.
    if let Some(parser) = parser
        && parser.is_parsing_fragment()
    {
        // 8. Repeatedly pop the current node off the stack of open elements until it is empty.
        // NB: This still runs for fragments, so that the elements left open at the end of the input get the steps that
        //     run when they're popped, such as a media element's blocked-on-parser flag being unset.
        parser.pop_all_open_elements();
        return;
    }

    let parser_host = parser.map_or(core::ptr::null_mut(), HtmlParser::host);

    // INTEROP: Blink and WebKit keep a parser object associated with media documents, so parser identity prevents stale
    //          completion after document.open(). Ladybird's media documents are parserless, so also compare a generation
    //          that changes whenever a replacement parser is associated with the Document.
    if parser_was_replaced(document, parser_host, parser_generation) {
        return;
    }

    if let Some(parser) = parser {
        // 1. If the active speculative HTML parser is not null, then stop the speculative HTML parser and return.
        if parser.has_active_speculative_html_parser() {
            parser.stop_the_speculative_html_parser();
            return;
        }

        // 2. Set the insertion point to undefined.
        // NB: A script that the parser is executing can get here through document.close(). Processing its end tag then
        //     lets the insertion point have the value of the old insertion point, which would define it again for a
        //     parser that has stopped, so the old insertion points are discarded as well.
        parser.discard_insertion_points();
    }

    // NB: The normal parser fetches nothing more.
    discard_speculative_preloads(document);

    // 3. Update the current document readiness to "interactive".
    update_the_current_document_readiness(document, DocumentReadyState::Interactive);

    // INTEROP: Step 3 can run a readystatechange event handler which calls document.open(), so recheck after it returns.
    if parser_was_replaced(document, parser_host, parser_generation) {
        return;
    }

    // 4. Pop all the nodes off the stack of open elements.
    // NB: The parser is still the Document's, which keeps it alive.
    if let Some(parser) = parser {
        parser.pop_all_open_elements();
    }

    // AD-HOC: Skip remaining steps when there's no browsing context.
    // This happens when parsing HTML via DOMParser or similar mechanisms.
    // Note: This diverges from the spec, which expects more steps to follow.
    if !has_browsing_context(document) {
        // Parsed via DOMParser, no need to wait for load events.
        update_the_current_document_readiness(document, DocumentReadyState::Complete);
        return;
    }

    // Steps 5-11 run as the state's progress checks find them ready to.
    let state = Rc::new(EndState {
        phase: Cell::new(Phase::WaitingForDeferredScripts),
        check_pending: Cell::new(false),
        fragment_target_awaiting_style_sheets: Cell::new(None),
        parser: parser_host,
        parser_generation,
        // SAFETY: The document is live.
        timeout: unsafe { web_html_the_end_start_timeout(document) },
    });
    // SAFETY: The document is live, and takes over a reference to the state.
    unsafe { web_html_the_end_set_document_state(document, Rc::into_raw(Rc::clone(&state)).cast()) };
    state.schedule_progress_check(document);
}

/// Runs "the end" for `document`, which `parser` stopped parsing.
pub(crate) fn run_the_end(document: &NodeCell, parser: &HtmlParser) {
    the_end(document, Some(parser), parser_generation(document));
}

/// Runs "the end" for `document`, which a parser that is no HTML parser stopped parsing.
pub(crate) fn run_the_end_without_an_html_parser(document: &NodeCell) {
    the_end(document, None, parser_generation(document));
}

/// Runs "the end" for `document`, which `parser` stopped parsing, or which the user agent acts as if it had stopped
/// parsing if `parser` is null, with the generation of the Document's parser from when that happened.
///
/// # Safety
///
/// `parser` must be null or the live parser of the C++ HTMLParser that parsed `document`. Called on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end(document: &NodeCell, parser: Option<&HtmlParser>, parser_generation: u64) {
    the_end(document, parser, parser_generation);
}

/// The deferred invocation of a progress check that web_html_the_end_defer_progress_check() asks for.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_the_end_run_progress_check(document: &NodeCell, timer: NonNull<c_void>) {
    // Perform a microtask checkpoint matching spin_until's pre-check semantics: pending microtasks (e.g. image
    // load-event delayer creation from update_the_image_data step 8) must be drained before checking parser progress.
    // SAFETY: This is called on the main thread.
    unsafe { web_html_parser_perform_pre_progress_microtask_checkpoint() };
    if let Some(state) = state_with_timeout(document, timer) {
        state.check_progress(document);
        state.check_pending.set(false);
    }
}

/// Runs `task`, which web_html_the_end_queue_task() queued.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end_run_task(document: &NodeCell, timer: NonNull<c_void>, task: Task) {
    let Some(state) = state_with_timeout(document, timer) else {
        return;
    };
    match task {
        Task::FireDOMContentLoaded => {
            // SAFETY: Guaranteed by the caller.
            let mut main_thread = unsafe { main_thread() };
            state.fire_dom_content_loaded(&mut main_thread, document);
        }
        Task::CompleteLoading => state.complete_loading(document),
    }
}

/// The steps of the task of step 9 that web_html_the_end_finish_loading_while_delaying_the_load_event() runs.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_the_end_finish_loading(document: &NodeCell, state: &EndState) {
    state.finish_loading(document);
}

/// Reports the steps of the Document's parser end state as stuck, if they are.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_the_end_timed_out(document: &NodeCell) {
    // SAFETY: The document is live.
    let state = unsafe { web_html_the_end_document_state(document) }.cast::<EndState>();
    // SAFETY: The Document keeps its state alive, and nothing here calls into C++.
    if let Some(state) = unsafe { state.as_ref() }
        && !matches!(state.phase.get(), Phase::Completed | Phase::Cancelled)
    {
        ak::dbgln!("HTMLParserEndState: timed out in phase {}", state.phase.get() as u8);
    }
}

/// Checks the progress of the parser end state `state` of `document` once the current task is done.
///
/// # Safety
///
/// `state` must be the parser end state of `document`. Called on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end_schedule_progress_check(document: &NodeCell, state: &EndState) {
    state.schedule_progress_check(document);
}

/// Cancels the parser end state `state`, and releases the Document's reference to it.
///
/// # Safety
///
/// `state` must be a reference that a Document took over from rust_html_the_end(), which is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end_cancel(state: *const EndState) {
    // SAFETY: Guaranteed by the caller.
    let state = unsafe { Rc::from_raw(state) };
    state.cancel();
}

/// Releases the Document's reference to its parser end state `state`.
///
/// # Safety
///
/// As for rust_html_the_end_cancel().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end_release(state: *const EndState) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Rc::from_raw(state) });
}

/// Visits the cells the parser end state `state` keeps alive with the GC::Cell::Visitor `visitor`.
///
/// # Safety
///
/// `visitor` must be a live visitor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end_visit_edges(state: &EndState, visitor: *mut c_void) {
    // SAFETY: Guaranteed by the caller. The state keeps its parser, its timer and its fragment target alive, which are
    //         live cells.
    unsafe {
        let mut visitor = Visitor::from_raw(visitor.cast::<GCVisitor>());
        if let Some(parser) = NonNull::new(state.parser) {
            visitor.visit_foreign_cell(parser);
        }
        visitor.visit_foreign_cell(state.timeout);
        if let Some(target) = state.fragment_target_awaiting_style_sheets.get() {
            visitor.visit_foreign_cell(target.cast());
        }
    }
}
