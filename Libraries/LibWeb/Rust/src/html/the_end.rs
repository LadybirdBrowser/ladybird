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
use std::rc::{Rc, Weak};

use ak::time::Duration;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libgc_api::Trace;
use libgc_api::Visitor;

use crate::bindings_hooks::{bindings_hooks, microtask_hooks};
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::style_update::update_style_for_element;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::dispatch::EVENT_INIT_BUBBLES;
use crate::dom::document::{
    UpdateLayoutReason, current_high_resolution_time, is_fully_active, set_ready_for_post_load_tasks, update_layout,
};
use crate::dom::document_load_event_delayer::{DocumentLoadEventDelayer, anything_is_delaying_the_load_event};
use crate::dom::insert::run_content_scripts_whose_time_came;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DocumentLoadTimingInfo, DocumentLoadingFlag, DocumentReadyState};
use crate::dom::node_ref::NodeRef;
use crate::dom::rendering_pending::readiness_changed;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::dom::{content_blocker, dispatch};
use crate::html::document_activation::completely_finish_loading;
use crate::html::document_lifecycle::run_the_printing_steps;
use crate::html::event_loop::task::{TaskSource, defer_steps_of_document, queue_a_global_task};
use crate::html::fragment_scrolling::{
    IndicatedPart, clear_pending_text_directives, determine_the_indicated_part, has_pending_text_directives,
    has_text_fragment_ranges, pending_text_directive_scroll_is_allowed,
    scroll_to_the_element_fragment_again_if_nothing_scrolled_since, scroll_to_the_fragment,
};
use crate::html::navigable_container::{container_of_node_navigable, node_navigable};
use crate::html::parser::HtmlParser;
use crate::html::script;
use crate::html::window::fire_a_page_transition_event;
use crate::html::window_hooks;
use crate::stage::MayRunScript;
use crate::stage::script_calls;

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

crate::stage::main_thread_ffi_entries!(without_host);

/// The raw word of the interned string "DOMContentLoaded".
const DOM_CONTENT_LOADED: usize = ak::fly_string_raw!("DOMContentLoaded");

/// The raw word of the interned string "readystatechange".
const READY_STATE_CHANGE: usize = ak::fly_string_raw!("readystatechange");

/// The operations C++ runs on the Document, see web_html_the_end_run(main_thread).
/// NB: Laid out as C++'s TheEndOperation.
#[repr(u8)]
#[derive(Clone, Copy)]
enum Operation {
    ReportFinishedLoading,
    NotifyOfReadiness,
    LogDOMContentLoadedStatsEvent,
    QueueIdleContentScripts,
    ReleaseServiceWorkerJobs,
    InvokeWebDriverBiDiDOMContentLoaded,
    LogLoadStatsEvent,
    InvokeWebDriverBiDiLoadComplete,
}

script_calls! {
    fn web_html_the_end_force_load_at_top(document: &NodeCell) -> bool;
    /// NB: Can run script.
    fn web_html_the_end_run(document: &NodeCell, operation: Operation);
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
    /// The parser that stopped parsing the Document, or none if the user agent acts as if it had.
    parser: Option<NonNull<HtmlParser>>,
    parser_generation: u64,
    /// Reports the steps as stuck once they have taken too long.
    timeout: Timer,
}

/// The field of a document's core that holds its parser end state, laid out as the pointer C++ sees it as.
#[repr(transparent)]
pub struct EndStateField(Cell<*const c_void>);

impl EndStateField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(core::ptr::null()))
    }

    /// A reference to the state, if the document has one.
    pub(crate) fn get(&self) -> Option<Rc<EndState>> {
        let state = self.0.get().cast::<EndState>();
        if state.is_null() {
            return None;
        }
        // SAFETY: The field holds a reference to its state, which this adds another to.
        Some(unsafe {
            Rc::increment_strong_count(state);
            Rc::from_raw(state)
        })
    }

    /// Makes the field hold `state`, and gives the state it held.
    fn replace(&self, state: Option<Rc<EndState>>) -> Option<Rc<EndState>> {
        let old_state = self
            .0
            .replace(state.map_or(core::ptr::null(), Rc::into_raw).cast())
            .cast::<EndState>();
        // SAFETY: The field held a reference to the state, which passes to the caller.
        (!old_state.is_null()).then(|| unsafe { Rc::from_raw(old_state) })
    }

    pub(crate) fn set(&self, state: Option<Rc<EndState>>) {
        drop(self.replace(state));
    }
}

// SAFETY: Visits the parser and the fragment target of the state, which are live cells that it keeps alive.
unsafe impl Trace for EndStateField {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: The document keeps its state alive while its edges are visited.
        let Some(state) = (unsafe { self.0.get().cast::<EndState>().as_ref() }) else {
            return;
        };
        // SAFETY: See above.
        unsafe {
            if let Some(parser) = state.parser {
                visitor.visit_foreign_cell(parser.cast());
            }
            if let Some(target) = state.fragment_target_awaiting_style_sheets.get() {
                visitor.visit_foreign_cell(target.cast());
            }
        }
    }
}

fn run(main_thread: &mut MayRunScript<'_>, document: &NodeCell, operation: Operation) {
    // SAFETY: The document is live.
    unsafe { web_html_the_end_run(main_thread, document, operation) }
}

fn node_of(document: &NodeCell) -> NodeRef {
    // SAFETY: The document is live, and its caller keeps it alive.
    unsafe { NodeRef::from_cell_unchecked(NonNull::from(document)) }
}

/// Whether `flag` of `document` is set.
fn has_loading_flag(document: &NodeCell, flag: DocumentLoadingFlag) -> bool {
    node_of(document).document_core().has_loading_flag(flag)
}

/// Has `update` change the load timing info of `document` given the current high resolution time given its relevant global
/// object.
fn update_load_timing_info(document: NodeRef, update: impl FnOnce(&mut DocumentLoadTimingInfo, f64)) {
    let core = document.document_core();
    let mut timing_info = core.load_timing_info();
    update(&mut timing_info, current_high_resolution_time(document));
    core.set_load_timing_info(timing_info);
}

fn update_layout_if_container_is_rendered(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if let Some(container) = container_of_node_navigable(document) {
        let container = AbstractElement::of_element(container);
        if !update_style_for_element(main_thread, container, FfiStyleUpdateMode::StopAtDisplayNone) {
            return;
        }
    }
    update_layout(main_thread, document, UpdateLayoutReason::DocumentReadinessComplete);
}

fn has_browsing_context(document: &NodeCell) -> bool {
    node_of(document).document_core().has_browsing_context()
}

/// https://html.spec.whatwg.org/multipage/dom.html#update-the-current-document-readiness
/// NB: Can run script.
pub(crate) fn update_the_current_document_readiness(
    main_thread: &mut MayRunScript<'_>,
    document: &NodeCell,
    readiness: DocumentReadyState,
) {
    let document_ref = NodeRef::from_cell(document, main_thread);

    // 1. If document's current document readiness equals readinessValue, then return.
    if document_ref.document_core().readiness() == readiness {
        return;
    }

    if readiness == DocumentReadyState::Complete {
        document_ref
            .document_core()
            .set_loading_flag(DocumentLoadingFlag::XmlParserActive, false);
    }

    // 2. Set document's current document readiness to readinessValue.
    document_ref.document_core().set_readiness(readiness);

    // NB: The expect links of a document only block its rendering while it is loading, see link.rs. Whatever stops the
    //     parser before it pops its stack of open elements leaves them blocking otherwise.
    crate::html::link::process_internal_resource_links(main_thread, document_ref);

    readiness_changed(document_ref);

    // 3. If document is associated with an HTML parser:
    if node_of(document).document_core().parser().is_some() {
        // 1. Let now be the current high resolution time given document's relevant global object.
        update_load_timing_info(document_ref, |timing_info, now| match readiness {
            // 2. If readinessValue is "complete", and document's load timing info's DOM complete time is 0, then set
            //    document's load timing info's DOM complete time to now.
            DocumentReadyState::Complete if timing_info.dom_complete_time == 0.0 => timing_info.dom_complete_time = now,
            // 3. Otherwise, if readinessValue is "interactive", and document's load timing info's DOM interactive time
            //    is 0, then set document's load timing info's DOM interactive time to now.
            DocumentReadyState::Interactive if timing_info.dom_interactive_time == 0.0 => {
                timing_info.dom_interactive_time = now;
            }
            _ => {}
        });
    }

    // 4. Fire an event named readystatechange at document.
    dispatch::fire_an_event(main_thread, document_ref, READY_STATE_CHANGE, 0);

    if readiness == DocumentReadyState::Complete {
        run(main_thread, document, Operation::ReportFinishedLoading);
    }

    // NB: A readystatechange listener can have updated the readiness again, and this tells of the current one.
    if node_of(document).document_core().readiness() == DocumentReadyState::Interactive {
        crate::svg::use_element::document_became_interactive(main_thread, node_of(document));
    }
    if node_of(document).document_core().readiness() != DocumentReadyState::Complete {
        content_blocker::refresh_removals(node_of(document));
    }
    run(main_thread, document, Operation::NotifyOfReadiness);
    content_blocker::apply_removals(main_thread, node_of(document));
    // AD-HOC: The content scripts of extensions that run once the document is interactive, or complete, run now.
    run_content_scripts_whose_time_came(main_thread, node_of(document));
}

/// Discards the fetches the speculative HTML parser of the Document's parser started.
pub(crate) fn discard_speculative_preloads(document: &NodeCell) {
    (bindings_hooks().discard_speculative_preloads)(document);
}

/// Lets go of the responses that the requests of the Document share while it loads, as its load has ended.
pub(crate) fn stop_sharing_responses(document: &NodeCell) {
    (bindings_hooks().stop_sharing_responses)(document);
}

/// Run Job holds a document's service worker jobs until it has dispatched DOMContentLoaded, which a document whose parser
/// was aborted never does.
pub(crate) fn release_service_worker_jobs(main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
    if node_of(document)
        .document_core()
        .has_service_worker_jobs_waiting_for_dom_content_loaded()
    {
        run(main_thread, document, Operation::ReleaseServiceWorkerJobs);
    }
}

/// Fires load at each svg element in the shadow-including tree of `document`, each one after the svg elements inside
/// it, until a listener replaces the document's parser, which changes its generation from `generation`.
fn fire_load_event_at_svg_elements(main_thread: &mut MayRunScript<'_>, document: &NodeCell, generation: u64) {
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

    let document = node_of(document);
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
                dispatch::fire_an_event(main_thread, svg, ak::fly_string_raw!("load"), 0);
            }
        });
    }
}

fn parser_generation(document: &NodeCell) -> u64 {
    node_of(document).document_core().parser_generation()
}

fn parser_was_replaced_or_aborted(document: &NodeCell, parser: Option<NonNull<HtmlParser>>, generation: u64) -> bool {
    let document = node_of(document);
    let core = document.document_core();
    core.parser_generation() != generation
        || core.parser() != parser
        || core.has_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted)
}

/// https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
pub(crate) fn force_load_at_top(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> bool {
    // SAFETY: The document is live.
    unsafe { web_html_the_end_force_load_at_top(main_thread, document.cell()) }
}

fn scroll_to_the_pending_text_directive(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let allow_text_directive_scroll = pending_text_directive_scroll_is_allowed(document);
    scroll_to_the_fragment(main_thread, document, allow_text_directive_scroll);
}

/// The element that is the indicated part of `document`, or none.
fn indicated_element(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> Option<NonNull<NodeCell>> {
    match determine_the_indicated_part(main_thread, document) {
        IndicatedPart::Element(element) => Some(NonNull::from(element.cell())),
        _ => None,
    }
}

impl EndState {
    fn create_timeout(state: Weak<Self>) -> Timer {
        const TIMEOUT_IN_SECONDS: i64 = 15;
        let event_loop = CoreEventLoop::current();
        let state = LoopBoundWeak::new(event_loop.clone(), state);
        Timer::create_single_shot(event_loop, Duration::from_seconds(TIMEOUT_IN_SECONDS), move || {
            if let Some(state) = state.upgrade()
                && !matches!(state.phase.get(), Phase::Completed | Phase::Cancelled)
            {
                ak::dbgln!("HTMLParserEndState: timed out in phase {}", state.phase.get() as u8);
            }
        })
    }

    fn is_cancelled(&self) -> bool {
        self.phase.get() == Phase::Cancelled
    }

    fn cancel(&self) {
        self.phase.set(Phase::Cancelled);
        self.timeout.stop();
    }

    /// Steps for a task or a deferred invocation, which run `steps` if this is still the parser end state of the
    /// document by then.
    // NB: The steps hold a weak reference, as nothing visits the cells of a state that its document no longer has.
    fn steps_unless_replaced(
        self: &Rc<Self>,
        steps: fn(&Rc<EndState>, &mut MayRunScript<'_>, NodeRef),
    ) -> impl FnOnce(&mut MayRunScript<'_>, NodeRef) + use<> {
        let expected_state = Rc::downgrade(self);
        move |main_thread, document| {
            if let Some(state) = document.document_core().parser_end_state().get()
                && core::ptr::eq(Rc::as_ptr(&state), expected_state.as_ptr())
            {
                steps(&state, main_thread, document);
            }
        }
    }

    fn schedule_progress_check(self: &Rc<Self>, document: &NodeCell) {
        if matches!(self.phase.get(), Phase::Completed | Phase::Cancelled) {
            return;
        }
        if self.check_pending.replace(true) {
            return;
        }
        // SAFETY: The document is live, and the steps run on the main thread.
        let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
        // NB: This performs a microtask checkpoint even if the document has another state by then.
        let check_progress = self.steps_unless_replaced(|state, main_thread, document| {
            state.check_progress(main_thread, document.cell());
            state.check_pending.set(false);
        });
        defer_steps_of_document(&mut main_thread, document, |main_thread, document| {
            // Perform a microtask checkpoint matching spin_until's pre-check semantics: pending microtasks (e.g. image
            // load-event delayer creation from update_the_image_data step 8) must be drained before checking parser
            // progress.
            (microtask_hooks(main_thread)
                .perform_a_checkpoint_outside_of_script
                .get(main_thread))();
            check_progress(main_thread, document);
        });
    }

    fn check_progress(self: &Rc<Self>, main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
        if self.is_cancelled() {
            return;
        }

        // AD-HOC: Bail out if the document is no longer fully active (e.g. navigated away from).
        if !is_fully_active(node_of(document)) {
            self.complete(document);
            return;
        }

        let document_ref = NodeRef::from_cell(document, main_thread);

        if let Some(target) = self.fragment_target_awaiting_style_sheets.get()
            && !script::has_a_style_sheet_that_is_blocking_scripts(document_ref)
        {
            self.fragment_target_awaiting_style_sheets.set(None);
            if indicated_element(main_thread, document_ref) == Some(target) {
                scroll_to_the_fragment(main_thread, document_ref, false);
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
                    if !script::is_ready_to_be_parser_executed(main_thread, first_script)
                        || script::has_a_style_sheet_that_is_blocking_scripts(document_ref)
                    {
                        return;
                    }

                    // 2. Execute the first script in the list of scripts that will execute when the document has
                    //    finished parsing.
                    script::execute_script(main_thread, first_script);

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

                self.advance_to_dom_content_loaded_phase(main_thread, document_ref);
            }
            Phase::WaitingForDOMContentLoaded => {
                // NB: The task queued by advance_to_dom_content_loaded_phase() advances the state once it has run.
            }
            Phase::WaitingForASAPScripts | Phase::WaitingForLoadEventDelay | Phase::Completed => {
                if self.phase.get() == Phase::WaitingForASAPScripts {
                    // NB: The parser and the scripts that execute when parsing has finished are done.
                    script::execute_scripts_waiting_for_parsing(main_thread, document_ref);
                    if self.is_cancelled() {
                        return;
                    }

                    // 7. Spin the event loop until the set of scripts that will execute as soon as possible and the
                    //    list of scripts that will execute in order as soon as possible are empty.
                    if script::has_scripts_to_execute_as_soon_as_possible(document_ref) {
                        return;
                    }

                    self.phase.set(Phase::WaitingForLoadEventDelay);

                    // AD-HOC: Update layout on entering this phase so the fetches that layout starts do not wait for
                    //         other delays.
                    update_layout_if_container_is_rendered(main_thread, document_ref);
                }

                if self.phase.get() == Phase::WaitingForLoadEventDelay {
                    // 8. Spin the event loop until there is nothing that delays the load event in the Document.
                    if anything_is_delaying_the_load_event(node_of(document)) {
                        return;
                    }
                }

                self.complete(document);
            }
            Phase::Cancelled => {}
        }
    }

    fn advance_to_dom_content_loaded_phase(self: &Rc<Self>, main_thread: &mut MayRunScript<'_>, document: NodeRef) {
        // AD-HOC: We need to scroll to the fragment on page load somewhere.
        // But a script that ran in step 5 above may have scrolled the page already,
        // so only do this if there is an actual fragment to avoid resetting the scroll position unexpectedly.
        // Spec bug: https://github.com/whatwg/html/issues/10914
        // https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
        // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
        if !force_load_at_top(main_thread, document) {
            if has_pending_text_directives(document) {
                scroll_to_the_pending_text_directive(main_thread, document);
            } else if let Some(indicated_element) = indicated_element(main_thread, document) {
                if script::has_a_style_sheet_that_is_blocking_scripts(document) {
                    self.fragment_target_awaiting_style_sheets.set(Some(indicated_element));
                } else {
                    scroll_to_the_fragment(main_thread, document, false);
                }
            }
        }

        self.phase.set(Phase::WaitingForDOMContentLoaded);

        // 6. Queue a global task on the DOM manipulation task source given the Document's relevant global object to
        //    run the following substeps:
        let steps = self.steps_unless_replaced(|state, main_thread, document| {
            state.fire_dom_content_loaded(main_thread, document.cell());
        });
        queue_a_global_task(main_thread, document, TaskSource::DOMManipulation, steps);
    }

    // NB: The substeps of the task of step 6.
    fn fire_dom_content_loaded(self: &Rc<Self>, main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
        if self.phase.get() != Phase::WaitingForDOMContentLoaded {
            return;
        }

        // 1. Set the Document's load timing info's DOM content loaded event start time to the current high resolution
        //    time given the Document's relevant global object.
        let document_ref = NodeRef::from_cell(document, main_thread);
        update_load_timing_info(document_ref, |timing_info, now| {
            timing_info.dom_content_loaded_event_start_time = now;
        });

        run(main_thread, document, Operation::LogDOMContentLoadedStatsEvent);

        // 2. Fire an event named DOMContentLoaded at the Document object, with its bubbles attribute initialized to
        //    true.
        dispatch::fire_an_event(main_thread, document_ref, DOM_CONTENT_LOADED, EVENT_INIT_BUBBLES);

        // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
        // If the document has no parser, or its parser has stopped parsing, then:
        // AD-HOC: Retain unmatched directives through the rest of the loading lifecycle. A load handler or
        //         load-delaying resource can make additional searchable content available, and the load-completion
        //         pass below performs the final search.
        if has_pending_text_directives(document_ref) && !force_load_at_top(main_thread, document_ref) {
            scroll_to_the_pending_text_directive(main_thread, document_ref);
        }

        // 3. Set the Document's load timing info's DOM content loaded event end time to the current high resolution
        //    time given the Document's relevant global object.
        update_load_timing_info(document_ref, |timing_info, now| {
            timing_info.dom_content_loaded_event_end_time = now;
        });
        run(main_thread, document, Operation::QueueIdleContentScripts);

        // NB: Run Job delays the service worker jobs that the document scheduled before this.
        release_service_worker_jobs(main_thread, document);

        // 4. Enable the client message queue of the ServiceWorkerContainer object whose associated service worker
        //    client is the Document object's relevant settings object.
        // AD-HOC: Not for an initial about:blank document, whose window and client a navigation can reuse. The
        //         document that replaces it enables the queue.
        //         https://github.com/w3c/ServiceWorker/issues/1091
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            (window_hooks::hooks(main_thread).enable_client_message_queue)(document);
        }

        // 5. Invoke WebDriver BiDi DOM content loaded with the Document's browsing context, and a new WebDriver BiDi
        //    navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi,
        //    status is "pending", and url is the Document object's URL.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            run(main_thread, document, Operation::InvokeWebDriverBiDiDOMContentLoaded);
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

    fn complete(self: &Rc<Self>, document: &NodeCell) {
        self.phase.set(Phase::Completed);

        // 9. Queue a global task on the DOM manipulation task source given the Document's relevant global object to run
        //    the following steps:
        // SAFETY: The document is live, and the steps run on the main thread.
        let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
        let steps = self.steps_unless_replaced(|state, main_thread, document| {
            state.complete_loading(main_thread, document.cell());
        });
        queue_a_global_task(&mut main_thread, document, TaskSource::DOMManipulation, steps);

        // NB: Step 11 (the Document is now ready for post-load tasks) runs inside the task queued above; see there.
    }

    // NB: The steps of the task of step 9.
    fn complete_loading(self: &Rc<Self>, main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
        if self.phase.get() != Phase::Completed {
            return;
        }
        // document.open() can replace the parser after this completion task
        // was queued but before it gets a chance to run. Do not let the old
        // parser mark the replacement document ready for post-load tasks.
        if parser_was_replaced_or_aborted(document, self.parser, self.parser_generation) {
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
        if is_fully_active(node_of(document)) {
            update_layout_if_container_is_rendered(main_thread, node_of(document));
        }
        if is_fully_active(node_of(document)) && anything_is_delaying_the_load_event(node_of(document)) {
            self.phase.set(Phase::WaitingForLoadEventDelay);
            self.schedule_progress_check(document);
            return;
        }

        self.timeout.stop();
        // NB: The caller keeps the state alive.
        node_of(document).document_core().parser_end_state().set(None);

        self.finish_loading(main_thread, document);
    }

    // NB: The steps of the task of step 9 that run while the load event is delayed.
    fn finish_loading(&self, main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
        let (parser, generation) = (self.parser, self.parser_generation);

        // Becoming ready reports this document's state to a container in another process, so delay the load event
        // first, until the load event handlers below have started any resources of their own.
        let _load_event_delayer = DocumentLoadEventDelayer::new(node_of(document));

        // 11. The Document is now ready for post-load tasks.
        // NB: The spec sets this synchronously after queueing this task, and relies on "spin the event loop"
        //     continuations being queued tasks to keep an ancestor document's load event behind this document's own
        //     load event and its container's load event. Our parser end state machine checks its progress from
        //     deferred invocations, which run ahead of queued tasks, so flip readiness inside this task instead;
        //     an ancestor then cannot complete until this task (and everything it queues) is already in the queue.
        //     WebKit and Blink time their equivalent flag the same way.
        set_ready_for_post_load_tasks(node_of(document), true);

        // 1. Update the current document readiness to "complete".
        update_the_current_document_readiness(main_thread, document, DocumentReadyState::Complete);

        // INTEROP: Step 1 can run a readystatechange event handler which calls document.open(), so recheck after it
        //          returns.
        if parser_was_replaced_or_aborted(document, parser, generation) {
            return;
        }

        // AD-HOC: We need to wait until the document ready state is complete before detaching the parser, otherwise the
        //         DOM complete time will not be set correctly.
        if parser.is_some() {
            node_of(document).document_core().detach_parser();
        }

        if self.is_cancelled() {
            return;
        }

        // 2. If the Document object's browsing context is null, then abort these steps.
        if !has_browsing_context(document) {
            return;
        }

        // AD-HOC: Give the document a styled, laid-out state before load listeners run. Style and
        //         layout otherwise wait for the next rendering update, and a load handler that
        //         changes style would fold its change into the document's very first style pass,
        //         where a transition it expects to start has no before-change style to start from.
        let document_ref = NodeRef::from_cell(document, main_thread);
        update_layout_if_container_is_rendered(main_thread, document_ref);

        // 3. Let window be the Document's relevant global object.
        // NB: C++ finds the window for each operation below that takes it.

        // AD-HOC: https://svgwg.org/svg2-draft/interact.html#LoadEvent
        //         "Note that due to it's relationship with Window the load event on 'svg' elements is only dispatched
        //         when all resources in the document have been completely loaded."
        //         The HTML spec has no step for it, so fire it here, at each svg element the document has, the
        //         innermost first, right before the window's, whose timing starts after them.
        fire_load_event_at_svg_elements(main_thread, document, generation);
        if parser_generation(document) != generation {
            return;
        }

        // 4. Set the Document's load timing info's load event start time to the current high resolution time given
        //    window.
        update_load_timing_info(document_ref, |timing_info, now| timing_info.load_event_start_time = now);

        run(main_thread, document, Operation::LogLoadStatsEvent);

        // 5. Fire an event named load at window, with legacy target override flag set.
        dispatch::fire_an_event_at_the_window(main_thread, document_ref, ak::fly_string_raw!("load"));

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
        if has_pending_text_directives(document_ref) {
            let scrolling_blocked_in_new_document = force_load_at_top(main_thread, document_ref);
            if !scrolling_blocked_in_new_document {
                scroll_to_the_pending_text_directive(main_thread, document_ref);
            }

            let text_fragment_was_found = has_text_fragment_ranges(document_ref);

            // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
            // 1. If pending text directives is not null, then:
            // 1. Set pending text directives to null.
            clear_pending_text_directives(main_thread, document_ref);

            if !scrolling_blocked_in_new_document
                && (!text_fragment_was_found || !pending_text_directive_scroll_is_allowed(document_ref))
            {
                // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
                // If a UA chooses not to scroll automatically, it must scroll a fallback element-id
                // into view, if provided, regardless of whether a text fragment was matched.
                scroll_to_the_fragment(main_thread, document_ref, false);
            }
        }

        if !force_load_at_top(main_thread, document_ref) {
            scroll_to_the_element_fragment_again_if_nothing_scrolled_since(main_thread, document_ref);
        }

        // 6. Invoke WebDriver BiDi load complete with the Document's browsing context, and a new WebDriver BiDi
        //    navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi,
        //    status is "complete", and url is the Document object's URL.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if !has_loading_flag(document, DocumentLoadingFlag::IsInitialAboutBlank) {
            run(main_thread, document, Operation::InvokeWebDriverBiDiLoadComplete);
        }

        // 7. Set the Document object's during-loading navigation ID for WebDriver BiDi to null.
        document_ref.document_core().clear_navigation_id();

        // 8. Set the Document's load timing info's load event end time to the current high resolution time given
        //    window.
        update_load_timing_info(document_ref, |timing_info, now| timing_info.load_event_end_time = now);

        // 9. Assert: Document's page showing is false.
        assert!(!has_loading_flag(document, DocumentLoadingFlag::PageShowing));

        // 10. Set the Document's page showing to true.
        document_ref
            .document_core()
            .set_loading_flag(DocumentLoadingFlag::PageShowing, true);

        // 11. Fire a page transition event named pageshow at window with false.
        let window = document_ref
            .relevant_window()
            .expect("a document with a browsing context has a Window");
        fire_a_page_transition_event(main_thread, window, ak::fly_string_raw!("pageshow"), false);

        // INTEROP: Step 11 can run a pageshow event handler which calls document.open(). As with the load event above,
        //          do not let this completion continue into the replacement document contents.
        if parser_generation(document) != generation {
            return;
        }

        // 12. Completely finish loading the Document.
        completely_finish_loading(main_thread, document_ref);

        // 13. Queue the navigation timing entry for the Document.
        (window_hooks::hooks(main_thread).queue_navigation_timing_entry)(document);

        // 10. If the Document's print when loaded flag is set, then run the printing steps.
        // NB: This runs inside the task queued above, like step 11; see there.
        if has_loading_flag(document, DocumentLoadingFlag::PrintWhenLoaded) {
            run_the_printing_steps(main_thread, document_ref);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#the-end
/// NB: Runs for the parser that stopped parsing `document`, or for none if the user agent acts as if it had stopped
///     parsing it, with the generation of the Document's parser from when that happened.
fn the_end(
    main_thread: &mut MayRunScript<'_>,
    document: &NodeCell,
    parser: Option<&HtmlParser>,
    parser_generation: u64,
) {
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
        parser.pop_all_open_elements(main_thread);
        return;
    }

    let document_parser = parser.map(NonNull::from);

    // INTEROP: Blink and WebKit keep a parser object associated with media documents, so parser identity prevents stale
    //          completion after document.open(). Ladybird's media documents are parserless, so also compare a generation
    //          that changes whenever a replacement parser is associated with the Document.
    if parser_was_replaced_or_aborted(document, document_parser, parser_generation) {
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
    update_the_current_document_readiness(main_thread, document, DocumentReadyState::Interactive);

    // INTEROP: Step 3 can run a readystatechange event handler which calls document.open(), so recheck after it returns.
    if parser_was_replaced_or_aborted(document, document_parser, parser_generation) {
        return;
    }

    // 4. Pop all the nodes off the stack of open elements.
    // NB: The parser is still the Document's, which keeps it alive.
    if let Some(parser) = parser {
        parser.pop_all_open_elements(main_thread);
    }

    // AD-HOC: Skip remaining steps when there's no browsing context.
    // This happens when parsing HTML via DOMParser or similar mechanisms.
    // Note: This diverges from the spec, which expects more steps to follow.
    if !has_browsing_context(document) {
        // Parsed via DOMParser, no need to wait for load events.
        update_the_current_document_readiness(main_thread, document, DocumentReadyState::Complete);
        return;
    }

    // Steps 5-11 run as the state's progress checks find them ready to.
    let state = Rc::new_cyclic(|state| EndState {
        phase: Cell::new(Phase::WaitingForDeferredScripts),
        check_pending: Cell::new(false),
        fragment_target_awaiting_style_sheets: Cell::new(None),
        parser: document_parser,
        parser_generation,
        timeout: EndState::create_timeout(state.clone()),
    });
    state.timeout.start();
    node_of(document)
        .document_core()
        .parser_end_state()
        .set(Some(Rc::clone(&state)));
    state.schedule_progress_check(document);
}

/// Runs "the end" for `document`, which `parser` stopped parsing.
pub(crate) fn run_the_end(main_thread: &mut MayRunScript<'_>, document: &NodeCell, parser: &HtmlParser) {
    the_end(main_thread, document, Some(parser), parser_generation(document));
}

/// Runs "the end" for `document`, which a parser that is no HTML parser stopped parsing.
pub(crate) fn run_the_end_without_an_html_parser(main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
    the_end(main_thread, document, None, parser_generation(document));
}

/// Runs "the end" for `document`, which `parser` stopped parsing, or which the user agent acts as if it had stopped
/// parsing if `parser` is null, with the generation of the Document's parser from when that happened.
///
/// # Safety
///
/// `parser` must be null or live. Called on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_the_end(document: &NodeCell, parser: Option<&HtmlParser>, parser_generation: u64) {
    if let Some(parser) = parser {
        assert!(parser.document() == node_of(document));
    }
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { may_run_script() };
    the_end(&mut main_thread, document, parser, parser_generation);
}

/// Has `document` see whether its parser or "the end" of its parser can go on once the current task is done, now that
/// something they wait for may be there, such as a script, a style sheet or the load event of a container.
pub(crate) fn schedule_parser_end_check(document: NodeRef) {
    // NB: No unit test parses a document to its end, which needs the event loop that C++ has.
    if cfg!(test) {
        return;
    }

    let core = document.document_core();
    if let Some(state) = core.parser_end_state().get() {
        state.schedule_progress_check(document.cell());
    }
    if let Some(parser) = core.parser() {
        // SAFETY: The document keeps its parser alive.
        unsafe { parser.as_ref() }.schedule_resume_check();
    }

    // NB: Whatever unblocked this document's load event may also have been the last thing delaying the load event of
    //     an ancestor document, since a container delays it while anything delays the load event of its active
    //     document. Wake ancestor parser end states so they notice.
    //     This implements the re-evaluation implied by "the end" step 8, which spins the event loop until there is
    //     nothing that delays the load event in the ancestor's document. Repeated wake-ups within one event loop
    //     turn coalesce into a single deferred progress check.
    if let Some(navigable) = node_navigable(document) {
        if let Some(container) = navigable.container() {
            schedule_parser_end_check(container.document());
        } else if !navigable.delays_the_load_event_of_its_container() {
            navigable.report_state_to_remote_container();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_the_end_has_dispatched_dom_content_loaded(document: &NodeCell) -> bool {
    let document = node_of(document);
    let core = document.document_core();
    core.parser_end_state().get().is_some_and(|state| {
        state.parser_generation == core.parser_generation()
            && matches!(
                state.phase.get(),
                Phase::WaitingForASAPScripts | Phase::WaitingForLoadEventDelay | Phase::Completed
            )
    })
}

pub(super) fn stop_loading_after_parsing(main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
    if let Some(state) = node_of(document).document_core().parser_end_state().get() {
        abort(main_thread, document);
        release_service_worker_jobs(main_thread, document);
        state.finish_loading(main_thread, document);
    }
}

pub(crate) fn abort(main_thread: &mut MayRunScript<'_>, document: &NodeCell) {
    cancel(document);
    script::discard_pending_parser_scripts(main_thread, node_of(document));
}

/// Cancels the parser end state of `document`, if it has one, which the Document then no longer has.
pub(crate) fn cancel(document: &NodeCell) {
    let document = node_of(document);
    let core = document.document_core();
    core.set_loading_flag(DocumentLoadingFlag::XmlParserActive, false);
    if let Some(state) = core.parser_end_state().replace(None) {
        state.cancel();
    }
}
