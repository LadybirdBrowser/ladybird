/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/document-lifecycle.html

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::time::Duration;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::Timer;
use libgc_api::ForeignCellRoot;
use libhttp_rust::cache::CacheMode;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::document_followers;
use super::event_loop::task::TaskSource;
use super::event_loop::task::queue_a_global_task;
use super::event_loop::task::queue_a_task_without_a_document;
use super::navigable::LocalNavigableRef;
use super::navigable::RawLocalNavigableRef;
use super::navigable::RawNavigableRef;
use super::navigable::ReceiveNavigable;
use super::navigable::root_navigables;
use super::navigable::rooted_navigable;
use super::navigable_container::destroy_child_navigables_with_their_container_document;
use super::navigable_container::node_navigable;
use super::navigable_container::report_container_state_of_child_navigables;
use super::parser::active_parser;
use super::script;
use super::the_end;
use super::the_end::schedule_parser_end_check;
use super::window::fire_a_page_transition_event;
use super::window_hooks;
use super::xml_parser;
use crate::animations::animated_style_updates::flush_throttled_animation_style_update;
use crate::animations::compositor_timers::stop_compositor_animation_timers;
use crate::bindings_hooks::bindings_hooks;
use crate::dom::dispatch::EVENT_INIT_BUBBLES;
use crate::dom::dispatch::fire_an_event;
use crate::dom::dispatch::{fire_an_event_at_the_window, fire_beforeunload_event};
use crate::dom::document::descendant_navigables;
use crate::dom::document::did_change_whether_it_delays_its_container;
use crate::dom::document::document_tree_child_navigables;
use crate::dom::document::invalidate_full_activity;
use crate::dom::document::release_held_parser_start;
use crate::dom::document::{is_active, is_fully_active, request_rendering_update};
use crate::dom::element::unblock_rendering;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_core::DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED;
use crate::dom::node_core::DOCUMENT_VISIBILITY_STATE_HIDDEN;
use crate::dom::node_core::DOCUMENT_VISIBILITY_STATE_VISIBLE;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_core::DocumentLoadingFlag;
use crate::dom::node_core::DocumentReadyState;
use crate::dom::node_core::DocumentUnloadTimingInfo;
use crate::dom::node_core::ParserStartHold;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::node_ref::RawNullableNodeRef;
use crate::dom::rendering_pending::tell_fonts_environment_changed;
use crate::dom::visual_viewport::record_initial_viewport_sizes;
use crate::layout::{tear_down_layout_tree, tear_down_layout_tree_and_release_frames};
use crate::page;
use crate::stage::MayRunScript;
use crate::stage::script_calls;
use crate::stage::{MainThread, ScriptHook};

use DocumentLifecycleOperation as Operation;
use DocumentLifecycleQuery as Query;

/// See DOM::Document::run_lifecycle_operation().
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DocumentLifecycleOperation {
    // Making active.
    TellBrowserDocumentIsActiveInNavigable,
    SetExecutionReadyFlag,
    ReportDeferredFinishedLoading,

    // Completely finishing loading.
    ForgetNavigationFetch,
    ReportHostedNavigableState,
    ReportCompletelyFinishedLoading,
    TellObserversDocumentCompletelyLoaded,

    // Unloading.
    TellExtensionsDocumentStoppedBeingActive,

    // Updating the visibility state.
    RenderingPendingDocumentChanged,
    RunPageVisibilityChangeSteps,

    // Destroying.
    TellBrowserDocumentIsGoingAway,
    TellObserversDocumentBecameInactive,
    RemoveTasks,
    LeaveNavigable,
    RemoveFromOwnerSetsOfWorkers,
    DidAbandonPage,
    DidAbandonDocument,

    // Aborting.
    InvokeWebDriverBiDiNavigationAborted,
}

/// See DOM::Document::answer_lifecycle_query().
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum DocumentLifecycleQuery {
    NavigableHasOngoingNavigation,
    WasFetchedByPost,
}

thread_local! {
    /// The termination nesting level of the event loop of the thread that has the documents.
    static TERMINATION_NESTING_LEVEL: Cell<u32> = const { Cell::new(0) };
}

/// The termination nesting level of the event loop.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#termination-nesting-level
pub fn termination_nesting_level() -> u32 {
    TERMINATION_NESTING_LEVEL.get()
}

/// What the bindings do as a document is hidden, shown, unloaded or destroyed. The steps can run script.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct DocumentLifecycleHooks {
    /// Has the page translate a nested document that completely finished loading, if the page is being translated.
    pub did_completely_finish_loading: fn(document: &NodeCell),
    /// Has the media elements of the document, which stops being active, leave the media session of the page.
    pub leave_media_session: ScriptHook<fn(document: &NodeCell)>,
    /// Abandons the notifications that the script of the document, which goes away, created, and has the document
    /// highlight no matches of find-in-page.
    pub stop_activity: ScriptHook<fn(document: &NodeCell)>,
    /// Makes disappear the WebSockets whose relevant global object is the document's Window, and answers whether there
    /// were any.
    pub make_disappear_all_web_sockets: ScriptHook<fn(document: &NodeCell) -> bool>,
    /// Forcibly closes the EventSources whose relevant global object is the document's Window.
    pub forcibly_close_all_event_sources: ScriptHook<fn(document: &NodeCell)>,
    /// Clears the map of active timers of the document's Window.
    pub clear_map_of_active_timers: fn(document: &NodeCell),
    /// Closes the connections to databases and to WebRTC peers.
    pub close_connections: ScriptHook<fn(document: &NodeCell)>,
    /// Has the document's Window no longer keep alive the objects that have pending activity.
    pub clear_objects_with_pending_activity: fn(document: &NodeCell),
    pub run_unloading_cleanup_steps_of_other_specifications: ScriptHook<fn(document: &NodeCell)>,
    /// Disentangles the ports of the document's Window, if it is still the document's.
    pub disentangle_ports: fn(document: &NodeCell),
    pub tell_resize_observers_document_was_destroyed: fn(document: &NodeCell),
    /// https://drafts.csswg.org/css-view-transitions-1/#view-transition-page-visibility-change-steps
    pub run_view_transition_page_visibility_change_steps: ScriptHook<fn(document: &NodeCell)>,
    pub run_page_visibility_change_steps_for_timers: ScriptHook<fn(document: &NodeCell)>,
}

/// What the bindings do for the lifecycle of documents. The hooks can run script, so nothing borrowed from the tree may
/// be held across a call.
pub(super) fn hooks(_main_thread: &mut MainThread<'_>) -> &'static DocumentLifecycleHooks {
    &bindings_hooks().document_lifecycle
}

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_dom_document_answer_lifecycle_query(document: RawNodeRef, query: DocumentLifecycleQuery) -> bool;
    /// Answers the unsafe shared current time if `new_document` is null.
    fn web_dom_document_unload_event_time(old_document: RawNodeRef, new_document: RawNullableNodeRef) -> f64;
    /// `unload` is an optional DOM::UnloadOfReplacedDocument.
    fn web_dom_document_set_unload_of_replaced_document(
        document: RawNodeRef,
        unload: NonNull<c_void>,
        unload_event_start_time: f64,
        unload_event_end_time: f64,
    );
    /// Leaves out the child navigables that another process hosts.
    fn web_html_local_navigable_for_each_child_navigable(
        navigable: RawLocalNavigableRef,
        context: *mut c_void,
        receive: ReceiveNavigable,
    );
    fn web_html_request_remote_document_abort(document: RawNodeRef, navigable: RawNavigableRef);
}

script_calls! {
    /// NB: Can run script.
    fn web_dom_document_run_lifecycle_operation(document: RawNodeRef, operation: DocumentLifecycleOperation);
    /// Answers whether the fetch was ongoing.
    fn web_dom_document_cancel_navigation_fetch(document: RawNodeRef) -> bool;
    /// Answers whether any fetch was ongoing.
    fn web_dom_document_cancel_other_fetches(document: RawNodeRef) -> bool;
    /// `check_id` is an HTML::CrossProcessId.
    fn web_html_confirm_unload(document: RawNodeRef, check_id: &CrossProcessId) -> bool;
    pub(crate) fn web_html_run_function(function: NonNull<c_void>);
}

pub(super) fn run(main_thread: &mut MayRunScript<'_>, document: NodeRef, operation: Operation) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_run_lifecycle_operation(main_thread, document, operation) };
}

pub(super) fn query(_: &mut MainThread<'_>, document: NodeRef, query: Query) -> bool {
    // SAFETY: The document is live.
    unsafe { web_dom_document_answer_lifecycle_query(document, query) }
}

fn is_salvageable(document: NodeRef) -> bool {
    !document
        .document_core()
        .has_lifecycle_flag(DocumentLifecycleFlag::IsUnsalvageable)
}

fn clear_salvageable(document: NodeRef) {
    document
        .document_core()
        .set_lifecycle_flag(DocumentLifecycleFlag::IsUnsalvageable, true);
}

pub(super) fn root_node(node: NodeRef) -> ForeignCellRoot {
    // SAFETY: The node is live, and tasks are dropped before the heap is destroyed.
    unsafe { ForeignCellRoot::new(NonNull::from(node.cell()).cast()) }
}

pub(super) fn rooted_node(root: &ForeignCellRoot) -> NodeRef {
    // SAFETY: The root was made from a node, and keeps it alive.
    unsafe { NodeRef::from_cell_unchecked(root.cell().cast::<NodeCell>()) }
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#printing-steps
///
/// Can run script, allocate and change the tree.
pub(crate) fn run_the_printing_steps(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // 1. The user agent may display a message to the user or return (or both).

    // 2. If the active sandboxing flag set of document has the sandboxed modals flag set, then return.
    if document
        .document_core()
        .active_sandboxing_flag_set()
        .contains(SandboxingFlagSet::SANDBOXED_MODALS)
    {
        return;
    }

    // 3. The user agent must fire an event named beforeprint at the relevant global object of document, as well as
    //    any child navigable in it.
    fire_a_print_event(main_thread, document, ak::fly_string_raw!("beforeprint"));

    // FIXME: 4. The user agent should offer the user the opportunity to obtain a physical form (or the representation
    //           of a physical form) of document. The user agent may wait for the user to either accept or decline
    //           before returning; if so, the user agent must pause while the method is waiting. Even if the user agent
    //           doesn't wait at this point, the user agent must use the state of the relevant documents as they are at
    //           this point in the algorithm if and when it eventually creates the alternate form.

    // 5. The user agent must fire an event named afterprint at the relevant global object of document, as well as any
    //    child navigables in it.
    fire_a_print_event(main_thread, document, ak::fly_string_raw!("afterprint"));
}

fn fire_a_print_event(main_thread: &mut MayRunScript<'_>, document: NodeRef, event_type: usize) {
    if let Some(window) = document.relevant_window() {
        fire_an_event(main_thread, window, event_type, 0);
    }

    // NB: The events go to the active windows of the child navigables that are in this process.
    for child_navigable in document_tree_child_navigables(document) {
        let child_navigable = rooted_navigable(&child_navigable).as_local();
        if let Some(child_document) = child_navigable.and_then(LocalNavigableRef::active_document)
            && let Some(window) = child_document.relevant_window()
        {
            fire_an_event(main_thread, window, event_type, 0);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-document-unsalvageable
fn make_document_unsalvageable(document: NodeRef, _reason: &str) {
    // FIXME: 1. Let details be a new not restored reason details whose reason is reason.
    // FIXME: 2. Append details to document's bfcache blocking details.

    // 3. Set document's salvageable state to false.
    clear_salvageable(document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_make_document_unsalvageable(document: EntryNode<'_>) {
    let (_, document) = document.enter();
    // FIXME: Pass the reason on.
    make_document_unsalvageable(document, "");
}

/// https://html.spec.whatwg.org/multipage/interaction.html#set-the-initial-visibility-state
fn set_the_initial_visibility_state(main_thread: &mut MayRunScript<'_>, document: NodeRef, visibility_state: u8) {
    // 1. Set document's visibility state to visibilityState.
    set_visibility_state_silently(main_thread, document, visibility_state);

    // 2. Queue a new VisibilityStateEntry whose visibility state is document's visibility state and whose timestamp
    //    is 0.
    (window_hooks::hooks(main_thread).queue_visibility_state_entry)(document.cell(), Some(0.0));

    // AD-HOC: Record the initial viewport and visual viewport state so that if the viewport changes before the
    //         first rendering update (e.g. in our fullscreen tests), change events are still fired.
    record_initial_viewport_sizes(main_thread, document);
}

/// Sets the visibility state of `document` without the event and the entry of a change, which a loaded page got before
/// it was saved.
pub(crate) fn set_visibility_state_silently(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    visibility_state: u8,
) {
    document.document_core().set_visibility_state(visibility_state);
    run(main_thread, document, Operation::RenderingPendingDocumentChanged);
    // The Window's timers follow the document's visibility from here on (see Bindings/Rust/src/html/timers.rs).
    (hooks(main_thread)
        .run_page_visibility_change_steps_for_timers
        .get(main_thread))(document.cell());
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_set_the_initial_visibility_state(document: EntryNode<'_>, visibility_state: u8) {
    let (mut main_thread, document) = document.enter_to_run_script();
    set_the_initial_visibility_state(&mut main_thread, document, visibility_state);
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/interaction.html#update-the-visibility-state
fn update_the_visibility_state(main_thread: &mut MayRunScript<'_>, document: NodeRef, visibility_state: u8) {
    let core = document.document_core();

    // 1. If document's visibility state equals visibilityState, then return.
    if core.visibility_state() == visibility_state {
        return;
    }

    // 2. Set document's visibility state to visibilityState.
    core.set_visibility_state(visibility_state);
    run(main_thread, document, Operation::RenderingPendingDocumentChanged);

    // 3. Queue a new VisibilityStateEntry whose visibility state is visibilityState and whose timestamp is the current
    //    high resolution time given document's relevant global object.
    (window_hooks::hooks(main_thread).queue_visibility_state_entry)(document.cell(), None);

    // FIXME: 4. Run the screen orientation change steps with document.

    // 5. Run the view transition page visibility change steps with document.
    (hooks(main_thread)
        .run_view_transition_page_visibility_change_steps
        .get(main_thread))(document.cell());

    // 6. Run any page visibility change steps which may be defined in other specifications, with visibility state and
    //    document.
    document_followers::document_visibility_changed(main_thread, document);
    run(main_thread, document, Operation::RunPageVisibilityChangeSteps);
    (hooks(main_thread)
        .run_page_visibility_change_steps_for_timers
        .get(main_thread))(document.cell());

    // 7. Fire an event named visibilitychange at document, with its bubbles attribute initialized to true.
    fire_an_event(
        main_thread,
        document,
        ak::fly_string_raw!("visibilitychange"),
        EVENT_INIT_BUBBLES,
    );

    if core.visibility_state() == DOCUMENT_VISIBILITY_STATE_VISIBLE {
        flush_throttled_animation_style_update(main_thread, document);
        request_rendering_update(document);
    } else {
        tell_fonts_environment_changed(document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_update_the_visibility_state(document: EntryNode<'_>, visibility_state: u8) {
    let (mut main_thread, document) = document.enter_to_run_script();
    update_the_visibility_state(&mut main_thread, document, visibility_state);
}

/// Step 2 of https://wicg.github.io/page-lifecycle/#freeze-steps, which Page::freeze() runs for each document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_fire_freeze_event(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    fire_an_event(&mut main_thread, document, ak::fly_string_raw!("freeze"), 0);
}

/// Step 2 of https://wicg.github.io/page-lifecycle/#resume-steps, which Page::resume() runs for each document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_fire_resume_event(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    fire_an_event(&mut main_thread, document, ak::fly_string_raw!("resume"), 0);
}

#[derive(Clone, Copy)]
enum UnloadTimingRecipient {
    NewDocument(NodeRef),
    /// An optional DOM::UnloadOfReplacedDocument, which newDocument takes the times from once it is created.
    UnloadOfReplacedDocument(NonNull<c_void>),
}

impl UnloadTimingRecipient {
    fn current_time(self, old_document: NodeRef) -> f64 {
        let new_document = match self {
            Self::NewDocument(new_document) => Some(new_document),
            Self::UnloadOfReplacedDocument(_) => None,
        };
        // SAFETY: The documents are live.
        unsafe { web_dom_document_unload_event_time(old_document, new_document.into()) }
    }
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document
fn unload(
    main_thread: &mut MayRunScript<'_>,
    old_document: NodeRef,
    unload_timing_recipient: Option<UnloadTimingRecipient>,
) {
    let core = old_document.document_core();

    // FIXME: 1. Assert: this is running as part of a task queued on oldDocument's relevant agent's event loop.

    // 2. Let unloadTimingInfo be a new document unload timing info.
    let mut unload_event_start_time = 0.0;
    let mut unload_event_end_time = 0.0;

    // 3. If newDocument is not given, then set unloadTimingInfo to null.
    // NB: unloadTimingInfo is null where unload_timing_recipient is none.

    // 4. Otherwise, if newDocument's event loop is not oldDocument's event loop, then the user agent may be unloading
    //    oldDocument in parallel. In that case, the user agent should set unloadTimingInfo to null.
    // NOTE: We unload oldDocument synchronously, so unloadTimingInfo remains non-null when newDocument is given.

    // 5. Let intendToKeepInBfcache be true if the user agent intends to keep oldDocument alive in a session history
    //    entry, such that it can later be used for history traversal.
    let intend_to_keep_in_bfcache = false;

    // 6. Let eventLoop be oldDocument's relevant agent's event loop.
    // 7. Increase eventLoop's termination nesting level by 1.
    TERMINATION_NESTING_LEVEL.set(TERMINATION_NESTING_LEVEL.get() + 1);

    // 8. Increase oldDocument's unload counter by 1.
    core.increment_unload_counter();
    invalidate_full_activity();

    // 9. If intendToKeepInBfcache is false, then set oldDocument's salvageable state to false.
    if !intend_to_keep_in_bfcache {
        clear_salvageable(old_document);
    }

    // 10. If oldDocument's page showing is true:
    // INTEROP: Other browsers run these steps for every document they unload, such as an initial about:blank or one that
    //          is still loading.
    //          https://github.com/whatwg/html/issues/12288
    // 1. Set oldDocument's page showing to false.
    core.set_loading_flag(DocumentLoadingFlag::PageShowing, false);

    // 2. Fire a page transition event named pagehide at oldDocument's relevant global object with oldDocument's
    //    salvageable state.
    let window = old_document
        .relevant_window()
        .expect("a document that is unloaded has a Window");
    fire_a_page_transition_event(
        main_thread,
        window,
        ak::fly_string_raw!("pagehide"),
        is_salvageable(old_document),
    );

    // 3. Update the visibility state of oldDocument to "hidden".
    update_the_visibility_state(main_thread, old_document, DOCUMENT_VISIBILITY_STATE_HIDDEN);

    // 11. If unloadTimingInfo is not null, then set unloadTimingInfo's unload event start time to the current high
    //     resolution time given newDocument's relevant global object, coarsened given oldDocument's relevant settings
    //     object's cross-origin isolated capability.
    if let Some(recipient) = unload_timing_recipient {
        unload_event_start_time = recipient.current_time(old_document);
    }

    // 12. If oldDocument's salvageable state is false, then fire an event named unload at oldDocument's relevant global
    //     object, with legacy target override flag set.
    if !is_salvageable(old_document) {
        fire_an_event_at_the_window(main_thread, old_document, ak::fly_string_raw!("unload"));
    }

    // 13. If unloadTimingInfo is not null, then set unloadTimingInfo's unload event end time to the current high
    //     resolution time given newDocument's relevant global object, coarsened given oldDocument's relevant settings
    //     object's cross-origin isolated capability.
    if let Some(recipient) = unload_timing_recipient {
        unload_event_end_time = recipient.current_time(old_document);
    }
    if let Some(UnloadTimingRecipient::UnloadOfReplacedDocument(unload)) = unload_timing_recipient {
        // SAFETY: The document is live, and C++ keeps the unload for the call.
        unsafe {
            web_dom_document_set_unload_of_replaced_document(
                old_document,
                unload,
                unload_event_start_time,
                unload_event_end_time,
            );
        }
    }

    // 14. Decrease eventLoop's termination nesting level by 1.
    TERMINATION_NESTING_LEVEL.set(TERMINATION_NESTING_LEVEL.get() - 1);

    // FIXME: 15. Set oldDocument's suspension time to the current high resolution time given document's relevant global object.

    // FIXME: 16. Set oldDocument's suspended timer handles to the result of getting the keys for the map of active timers.

    // FIXME: 17. Set oldDocument's has been scrolled by the user to false.

    // 18. Run any unloading document cleanup steps for oldDocument that are defined by this specification and other
    //     applicable specifications.
    run_unloading_document_cleanup_steps(main_thread, old_document);

    // FIXME: 19. If oldDocument's node navigable is a top-level traversable, build not restored reasons for a top-level
    //     traversable and its descendants given oldDocument's node navigable.

    // 20. If oldDocument's salvageable state is false, then destroy oldDocument.
    if !is_salvageable(old_document) {
        destroy(main_thread, old_document);
    }

    // 21. Decrease oldDocument's unload counter by 1.
    core.decrement_unload_counter();
    invalidate_full_activity();

    // 22. If newDocument is given, newDocument's was created via cross-origin redirects is false, and newDocument's
    //     origin is the same as oldDocument's origin, then set newDocument's previous document unload timing to
    //     unloadTimingInfo.
    if let Some(UnloadTimingRecipient::NewDocument(new_document)) = unload_timing_recipient
        && !new_document.document_core().was_created_via_cross_origin_redirects()
        && new_document
            .document_core()
            .origin
            .get()
            .is_same_origin(&old_document.document_core().origin.get())
    {
        new_document
            .document_core()
            .set_previous_document_unload_timing(DocumentUnloadTimingInfo {
                unload_event_start_time,
                unload_event_end_time,
            });
    }

    (hooks(main_thread).leave_media_session.get(main_thread))(old_document.cell());
    stop_compositor_animation_timers(old_document);
    tear_down_layout_tree(main_thread, old_document);
    run(
        main_thread,
        old_document,
        Operation::TellExtensionsDocumentStoppedBeingActive,
    );
    schedule_parser_end_check(old_document);
    tell_observers_document_became_inactive(main_thread, old_document);
}

fn tell_observers_document_became_inactive(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if document
        .document_core()
        .observers_consider_document_fully_active()
        .replace(false)
    {
        document_followers::document_became_inactive(main_thread, document);
        run(main_thread, document, Operation::TellObserversDocumentBecameInactive);
    }
}

/// # Safety
///
/// `unload_of_replaced_document` must be null or point at an optional DOM::UnloadOfReplacedDocument that outlives the
/// call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_unload_a_document(
    old_document: EntryNode<'_>,
    new_document: Option<&NodeCell>,
    unload_of_replaced_document: *mut c_void,
) {
    let (mut main_thread, old_document) = old_document.enter_to_run_script();
    let unload_timing_recipient = match new_document {
        Some(new_document) => {
            let new_document = NodeRef::from_cell(new_document, &main_thread);
            Some(UnloadTimingRecipient::NewDocument(new_document))
        }
        None => NonNull::new(unload_of_replaced_document).map(UnloadTimingRecipient::UnloadOfReplacedDocument),
    };
    unload(&mut main_thread, old_document, unload_timing_recipient);
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unloading-document-cleanup-steps
fn run_unloading_document_cleanup_steps(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // 1. Let window be document's relevant global object.

    // 2. For each WebSocket object webSocket whose relevant global object is window, make disappear webSocket.
    //    If this affected any WebSocket objects, then make document unsalvageable given document and "websocket".
    if (hooks(main_thread).make_disappear_all_web_sockets.get(main_thread))(document.cell()) {
        make_document_unsalvageable(document, "websocket");
    }

    // FIXME: 3. For each WebTransport object transport whose relevant global object is window, run the context cleanup steps given transport.

    // FIXME: 4. Run the digital credentials unloading steps given document.

    // 5. If document's salvageable state is false:
    if !is_salvageable(document) {
        // 1. For each EventSource object eventSource whose relevant global object is equal to window, forcibly close eventSource.
        (hooks(main_thread).forcibly_close_all_event_sources.get(main_thread))(document.cell());

        // 2. Clear window's map of active timers.
        (hooks(main_thread).clear_map_of_active_timers)(document.cell());
    }

    // https://w3c.github.io/IndexedDB/#database-connection
    // If the execution context where the connection was created is destroyed
    // (for example due to the user navigating away from that page), the connection is closed.
    // AD-HOC: We have no way to detect when the execution context that created the connection is destroyed, and
    //         making LibJS notify us of that would undoubtedly be very costly to performance. All other browsers also
    //         opt not to follow the spec exactly in regards to this, instead letting the connection stay open until
    //         GC collects it. However, we need to be proactive about this when navigating for the sake of test-web.
    (hooks(main_thread).close_connections.get(main_thread))(document.cell());

    // AD-HOC: An unloaded document's objects have no activity left to finish, so the window stops keeping them alive.
    (hooks(main_thread).clear_objects_with_pending_activity)(document.cell());

    (hooks(main_thread)
        .run_unloading_cleanup_steps_of_other_specifications
        .get(main_thread))(document.cell());
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document
fn destroy(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let core = document.document_core();

    // NB: A held parser start of a document that goes away is never released.
    core.parser_start_hold_cap.clear();
    core.parser_start_hold().set(ParserStartHold::None);

    (hooks(main_thread).leave_media_session.get(main_thread))(document.cell());
    run(main_thread, document, Operation::TellBrowserDocumentIsGoingAway);

    // FIXME: 1. Assert: this is running as part of a task queued on document's relevant agent's event loop.

    // NB: Every way a page goes away ends up here: navigating, closing its tab, and discarding it. When the process
    //     lives on, nothing else would tell the heap that the page has just become garbage. Frames can come and go
    //     frequently, so let the heap reclaim their old cells at the next collection without scheduling one.
    let garbage_navigable =
        node_navigable(document).filter(|_| !core.has_loading_flag(DocumentLoadingFlag::IsInitialAboutBlank));
    let document_becomes_garbage = garbage_navigable.is_some();
    let page_becomes_garbage = garbage_navigable.is_some_and(|navigable| navigable.is_top_level_traversable());

    // FIXME: 2. Mark a document as destroyed given document.

    // 3. Abort document.
    abort(main_thread, document);

    (hooks(main_thread).stop_activity.get(main_thread))(document.cell());
    stop_compositor_animation_timers(document);
    core.active_refresh_timer.clear();

    // AD-HOC: Notify document observers that this document became inactive.
    //         This handles iframe-removal destruction, which doesn't otherwise go through unload().
    tell_observers_document_became_inactive(main_thread, document);

    // 4. Set document's salvageable state to false.
    clear_salvageable(document);

    // AD-HOC: Disentangle the ports of the window's realm, which closes the transports of the channels that document
    //         took part in, so that the ports at their other ends learn that nothing arrives any more. A window that
    //         was reused for another document, or that the document created once this one is unloaded takes over, keeps
    //         its ports. The specification once did this here, as steps of destroying a document, and no longer does.
    if !core.window_is_taken_over_after_unload() {
        (hooks(main_thread).disentangle_ports)(document.cell());
    }

    // 5. Run any unloading document cleanup steps for document that are defined by this specification and other applicable specifications.
    run_unloading_document_cleanup_steps(main_thread, document);

    // AD-HOC: Destruction does not go through unload(). Tear the layout tree down now instead of holding it until
    //         finalization. A destroyed document presents no frame again, so it lets go of the frames it presented and
    //         published, which would otherwise keep its whole layout and paint state alive until it is collected.
    tear_down_layout_tree_and_release_frames(main_thread, document);

    // 6. Remove any tasks whose document is document from any task queue (without running those tasks).
    // AD-HOC: Except for a task that's kept while unrunnable, since its element can still be adopted into a document
    //         that can run it.
    run(main_thread, document, Operation::RemoveTasks);

    // AD-HOC: Destroying the document abandons "the end", whose remaining steps run in tasks that step 6 just
    //         removed. Cancel its state, so that its timeout doesn't report it as stuck.
    the_end::cancel(document.cell());

    // AD-HOC: Mark this document as destroyed so we can remove tasks from the queue that will never be able to run.
    core.set_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed, true);
    run(main_thread, document, Operation::RenderingPendingDocumentChanged);
    (hooks(main_thread).tell_resize_observers_document_was_destroyed)(document.cell());

    // 7. Set document's browsing context to null.
    core.clear_browsing_context();

    // Not in the spec:
    destroy_child_navigables_with_their_container_document(main_thread, document);

    // 8. Set document's node navigable's active session history entry's document state's document to null.
    run(main_thread, document, Operation::LeaveNavigable);

    // 9. Remove document from the owner set of each WorkerGlobalScope object whose set contains document.
    run(main_thread, document, Operation::RemoveFromOwnerSetsOfWorkers);

    // FIXME: 10. For each workletGlobalScope in document's worklet global scopes, terminate workletGlobalScope.

    if page_becomes_garbage {
        run(main_thread, document, Operation::DidAbandonPage);
    } else if document_becomes_garbage {
        run(main_thread, document, Operation::DidAbandonDocument);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_destroy_a_document(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    destroy(&mut main_thread, document);
}

// NB: The garbage collector does not trace these, so they must root the cells they capture.
type AfterAllDestruction = Box<dyn FnOnce(&mut MayRunScript<'_>)>;

const DESTRUCTION_TIMEOUT_MS: i64 = 15000;

struct Destruction {
    document: ForeignCellRoot,
    /// The size of childNavigables, less numberDestroyed.
    remaining_child_navigables: Cell<usize>,
    after_all_destruction: Cell<Option<AfterAllDestruction>>,
    timeout: Timer,
}

impl Destruction {
    fn increment_number_destroyed(&self, main_thread: &mut MainThread<'_>) {
        let remaining = self.remaining_child_navigables.get() - 1;
        self.remaining_child_navigables.set(remaining);

        // 5. Wait until numberDestroyed equals childNavigable's size.
        if remaining > 0 {
            return;
        }
        self.timeout.stop();

        // 6. Queue a global task on the navigation and traversal task source given document's relevant global object to
        //    perform the following steps:
        // NB: The document may have stopped being fully active, in which case a task of its own would never run.
        let after_all_destruction = self.after_all_destruction.take();
        queue_a_task_without_a_document(
            main_thread,
            rooted_node(&self.document),
            TaskSource::NavigationAndTraversal,
            |main_thread, document| finish_destroying(main_thread, document, after_all_destruction),
        );
    }
}

fn finish_destroying(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    after_all_destruction: Option<AfterAllDestruction>,
) {
    // 1. Destroy document.
    destroy(main_thread, document);

    // 2. If afterAllDestruction was given, then run it.
    if let Some(after_all_destruction) = after_all_destruction {
        after_all_destruction(main_thread);
    }
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document-and-its-descendants
fn destroy_a_document_and_its_descendants(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    after_all_destruction: Option<AfterAllDestruction>,
) {
    // 1. If document is not fully active:
    if !is_fully_active(document) {
        // 1. Let reason be a string from user-agent specific blocking reasons. If none apply, then let reason be
        //    "masked".
        // FIXME: user-agent specific blocking reasons.
        let reason = "masked";

        // 2. Make document unsalvageable given document and reason.
        make_document_unsalvageable(document, reason);

        // FIXME: 3. If document's node navigable is a top-level traversable, build not restored reasons for a top-level
        //    traversable and its descendants given document's node navigable.
    }

    // 2. Let childNavigables be document's child navigables.
    let navigable =
        node_navigable(document).expect("only the active document of a navigable has descendants to destroy");
    // SAFETY: The navigable is live.
    let child_navigables = root_navigables(|context, receive| unsafe {
        web_html_local_navigable_for_each_child_navigable(navigable, context, receive);
    });

    if child_navigables.is_empty() {
        // 6. Queue a global task on the navigation and traversal task source given document's relevant global object to
        //    perform the following steps:
        queue_a_global_task(
            main_thread,
            document,
            TaskSource::NavigationAndTraversal,
            |main_thread, document| finish_destroying(main_thread, document, after_all_destruction),
        );
        return;
    }

    // 3. Let numberDestroyed be 0.
    let destruction = Rc::new(Destruction {
        document: root_node(document),
        remaining_child_navigables: Cell::new(child_navigables.len()),
        after_all_destruction: Cell::new(after_all_destruction),
        timeout: Timer::create_single_shot(
            CoreEventLoop::current(),
            Duration::from_milliseconds(DESTRUCTION_TIMEOUT_MS),
            || ak::dbgln!("FIXME: Document unload/destruction timed out"),
        ),
    });
    destruction.timeout.start();

    // 4. For each childNavigable of childNavigables, queue a global task on the navigation and traversal task source
    //    given childNavigable's active window to perform the following steps:
    for child_navigable in child_navigables {
        // 1. Let incrementDestroyed be an algorithm step which increments numberDestroyed.
        let destruction = Rc::clone(&destruction);
        let increment_destroyed =
            move |main_thread: &mut MayRunScript<'_>| destruction.increment_number_destroyed(main_thread);

        // A child navigable may have already unloaded its active document (and window) by the time
        // the parent starts destruction. In that case there is no global task target; it is already
        // destroyed for the purposes of this algorithm.
        let Some(active_document) = active_document_of(&child_navigable) else {
            increment_destroyed(main_thread);
            continue;
        };

        // 2. Destroy a document and its descendants given childNavigable's active document and incrementDestroyed.
        queue_a_global_task(
            main_thread,
            active_document,
            TaskSource::NavigationAndTraversal,
            move |main_thread, _| match active_document_of(&child_navigable) {
                Some(active_document) => {
                    destroy_a_document_and_its_descendants(
                        main_thread,
                        active_document,
                        Some(Box::new(increment_destroyed)),
                    );
                }
                None => increment_destroyed(main_thread),
            },
        );
    }
}

fn active_document_of(navigable: &ForeignCellRoot) -> Option<NodeRef> {
    rooted_navigable(navigable)
        .as_local()
        .and_then(LocalNavigableRef::active_document)
}

/// # Safety
///
/// `after_all_destruction` must be null or a live GC::Function<void()>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_destroy_a_document_and_its_descendants(
    document: EntryNode<'_>,
    after_all_destruction: *mut c_void,
) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let after_all_destruction = NonNull::new(after_all_destruction).map(|function| {
        // SAFETY: The function is live, and tasks are dropped before the heap is destroyed.
        let function = unsafe { ForeignCellRoot::new(function) };
        // SAFETY: The root keeps the function alive.
        let run: AfterAllDestruction =
            Box::new(move |main_thread| unsafe { web_html_run_function(main_thread, function.cell()) });
        run
    });
    destroy_a_document_and_its_descendants(&mut main_thread, document, after_all_destruction);
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#abort-a-document
fn abort(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let core = document.document_core();

    // FIXME: 1. Assert: this is running as part of a task queued on document's relevant agent's event loop.

    // 2. Cancel any instances of the fetch algorithm in the context of document,
    //    discarding any tasks queued for them, and discarding any further data received from the network for them.
    //    If this resulted in any instances of the fetch algorithm being canceled
    //    or any queued tasks or any network data getting discarded,
    //    then make document unsalvageable given document and "fetch".
    // SAFETY: The document is live.
    let canceled_navigation_fetch = unsafe { web_dom_document_cancel_navigation_fetch(main_thread, document) };

    // NB: An aborted document may never become completely loaded. Its load is over, so the requests it makes from now
    //     on must not use the cache mode of its navigation anymore.
    if core.navigation_cache_mode().replace(CacheMode::Default) != CacheMode::Default
        && !core.has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded)
    {
        report_container_state_of_child_navigables(main_thread, document);
    }
    the_end::stop_sharing_responses(document.cell());

    // SAFETY: The document is live.
    let canceled_other_fetches = unsafe { web_dom_document_cancel_other_fetches(main_thread, document) };
    if canceled_navigation_fetch || canceled_other_fetches {
        make_document_unsalvageable(document, "fetch");
    }

    // 3. If document's during-loading navigation ID for WebDriver BiDi is non-null:
    if core.navigation_id().is_some() {
        // 1. Invoke WebDriver BiDi navigation aborted with document's node navigable and a new WebDriver BiDi navigation
        //    status whose id is document's during-loading navigation ID for WebDriver BiDi, status is "canceled", and
        //    url is document's URL.
        run(main_thread, document, Operation::InvokeWebDriverBiDiNavigationAborted);

        // 2. Set document's during-loading navigation ID for WebDriver BiDi to null.
        core.clear_navigation_id();
    }

    let parser = active_parser(document);
    // SAFETY: The document keeps its parser alive.
    let parser_has_stopped = parser.is_some_and(|parser| unsafe { parser.as_ref() }.is_stopped());
    // AD-HOC: Don't complete a document that's being replaced, or discard fetched scripts on a page whose
    //         script-inserted scripts wait for the parser's scripts to finish.
    let preserve_deferred_scripts = parser_has_stopped
        && (core.unload_counter() > 0
            || query(main_thread, document, Query::NavigableHasOngoingNavigation)
            || script::script_inserted_scripts_wait_for_parsing(document));

    // AD-HOC: Step 4 would prevent document.open() from writing replacement contents when it stops a navigation.
    //         Once parsing ends, cancel the pending scripts and load event without marking the parser aborted.
    if !preserve_deferred_scripts && core.parser().is_some() && core.parser_end_state().get().is_some() {
        the_end::stop_loading_after_parsing(main_thread, document.cell());
    }
    // 4. If document has an active parser:
    else if (parser.is_some() && !preserve_deferred_scripts)
        || core.has_loading_flag(DocumentLoadingFlag::XmlParserActive)
    {
        // 1. Set document's active parser was aborted to true.
        core.set_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted, true);

        // 2. Abort that parser with updateReadiness set to true.
        match parser {
            // SAFETY: The document keeps its parser alive.
            Some(parser) => unsafe { parser.as_ref() }.abort(main_thread, true),
            None => xml_parser::abort_parser(main_thread, document.cell()),
        }

        // 3. Make document unsalvageable given document and "parser-aborted".
        make_document_unsalvageable(document, "parser-aborted");
    }
    // AD-HOC: Abort a navigation's parser that hasn't been created yet too, as step 11 of document.open() does, and
    //         update the document's readiness as aborting it with updateReadiness set to true would.
    else if core.has_loading_flag(DocumentLoadingFlag::NavigationParserIsPending) {
        core.set_loading_flag(DocumentLoadingFlag::NavigationParserIsPending, false);
        core.set_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted, true);
        core.set_open_flag(DOCUMENT_OPEN_NAVIGATION_PARSER_WAS_ABORTED, true);
        core.deferred_parser_start().clear();
        // NB: The parser that the hold kept from starting will not start, so the hold has nothing left to hold.
        release_held_parser_start(main_thread, document);
        the_end::update_the_current_document_readiness(main_thread, document.cell(), DocumentReadyState::Interactive);
        the_end::update_the_current_document_readiness(main_thread, document.cell(), DocumentReadyState::Complete);
        the_end::release_service_worker_jobs(main_thread, document.cell());
    }

    if core.has_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted) {
        did_change_whether_it_delays_its_container(document);
    }

    // NB: Stopped fetches discard their completion tasks, so their elements cannot release rendering themselves.
    let render_blocking_elements = core.render_blocking_elements();
    while !render_blocking_elements.is_empty() {
        unblock_rendering(main_thread, render_blocking_elements.get(0));
    }
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#abort-a-document-and-its-descendants
pub(super) fn abort_a_document_and_its_descendants(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // FIXME: 1. Assert: this is running as part of a task queued on document's relevant agent's event loop.

    // 2. Let descendantNavigables be document's descendant navigables.
    let descendant_navigables = descendant_navigables(document);

    // 3. For each descendantNavigable of descendantNavigables, queue a global task on the navigation and traversal task source given descendantNavigable's active window to perform the following steps:
    for descendant_navigable in descendant_navigables {
        // NB: The active window of a descendant hosted by another process is there. The Hub process queues the task in
        //     that process, on the descendant's document, whose descendants that process aborts in turn; the
        //     salvageable state it finds does not come back here, and Ladybird keeps no document alive on it.
        let navigable = rooted_navigable(&descendant_navigable);
        let Some(local_navigable) = navigable.as_local() else {
            if navigable.parent().is_some_and(|parent| parent.as_local().is_some()) {
                // SAFETY: The document and the navigable are live.
                unsafe { web_html_request_remote_document_abort(document, navigable) };
            }
            continue;
        };

        let active_document = local_navigable
            .active_document()
            .expect("a descendant navigable has an active document");
        let document = root_node(document);
        queue_a_global_task(
            main_thread,
            active_document,
            TaskSource::NavigationAndTraversal,
            move |main_thread, _| {
                let local_navigable = rooted_navigable(&descendant_navigable)
                    .as_local()
                    .expect("a local navigable stays one");

                // NOTE: This is not in the spec but we need to abort ongoing navigations in all descendant navigables.
                //       See https://github.com/whatwg/html/issues/9711
                local_navigable.stop_ongoing_navigation(main_thread);

                // 1. Abort descendantNavigable's active document.
                let active_document = local_navigable
                    .active_document()
                    .expect("the task only runs while the navigable has an active document");
                abort(main_thread, active_document);

                // 2. If descendantNavigable's active document's salvageable is false, then set document's salvageable to false.
                if !is_salvageable(active_document) {
                    clear_salvageable(rooted_node(&document));
                }
            },
        );
    }

    // 4. Abort document.
    abort(main_thread, document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_abort_a_document_and_its_descendants(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    abort_a_document_and_its_descendants(&mut main_thread, document);
}

pub(super) struct StepsToFireBeforeunloadResult {
    pub(super) unload_prompt_shown: bool,
    pub(super) unload_prompt_canceled: bool,
}

fn showing_an_unload_prompt_is_unlikely_to_be_annoying_deceptive_or_pointless(document: NodeRef) -> bool {
    // FIXME: Propagate enough WebDriver session information to test for exactly one active HTTP-only,
    //        non-BiDi session instead of treating any active WebDriver session as equivalent.
    if (page::hooks().is_webdriver_active)(document.cell()) {
        return false;
    }

    // FIXME: Revisit this approximation of "unlikely to be annoying, deceptive, or pointless".
    is_active(document)
        && is_fully_active(document)
        && document.document_core().visibility_state() == DOCUMENT_VISIBILITY_STATE_VISIBLE
}

/// Runs script.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#steps-to-fire-beforeunload
pub(super) fn steps_to_fire_beforeunload(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    mut unload_prompt_shown: bool,
    check_id: &CrossProcessId,
) -> StepsToFireBeforeunloadResult {
    let core = document.document_core();

    // 1. Let unloadPromptCanceled be false.
    let mut unload_prompt_canceled = false;

    // 2. Increase the document's unload counter by 1.
    core.increment_unload_counter();
    invalidate_full_activity();

    // 3. Increase document's relevant agent's event loop's termination nesting level by 1.
    TERMINATION_NESTING_LEVEL.set(TERMINATION_NESTING_LEVEL.get() + 1);

    // 4. Let eventFiringResult be the result of firing an event named beforeunload at document's relevant global object,
    //    using BeforeUnloadEvent, with the cancelable attribute initialized to true.
    // NB: This is whether eventFiringResult is true and the returnValue attribute of event is the empty string.
    let may_unload = fire_beforeunload_event(main_thread, document);

    // 5. Decrease document's relevant agent's event loop's termination nesting level by 1.
    TERMINATION_NESTING_LEVEL.set(TERMINATION_NESTING_LEVEL.get() - 1);

    let sandboxing_flags = document.document_core().active_sandboxing_flag_set();

    // 6. If all of the following are true:
    //    - unloadPromptShown is false;
    if !unload_prompt_shown
        //    - document's active sandboxing flag set does not have its sandboxed modals flag set;
        && !sandboxing_flags.contains(SandboxingFlagSet::SANDBOXED_MODALS)
        //    - document's relevant global object has sticky activation;
        && window_hooks::has_sticky_activation(main_thread, document)
        //    - eventFiringResult is false, or the returnValue attribute of event is not the empty string; and
        && !may_unload
        //    - showing an unload prompt is unlikely to be annoying, deceptive, or pointless,
        && showing_an_unload_prompt_is_unlikely_to_be_annoying_deceptive_or_pointless(document)
    {
        // 1. Set unloadPromptShown to true.
        unload_prompt_shown = true;

        // FIXME: 2. Let userPromptHandler be the result of WebDriver BiDi user prompt opened with document's relevant
        //           global object, "beforeunload", and "".
        // FIXME: 3. If userPromptHandler is "dismiss", then set unloadPromptCanceled to true.

        // FIXME: 4. If userPromptHandler is "none":
        // 1. Ask the user to confirm that they wish to unload the document, and pause while waiting for the user's
        //    response.
        // SAFETY: The document is live.
        let confirmed = unsafe { web_html_confirm_unload(main_thread, document, check_id) };

        // 2. If the user did not confirm the page navigation, then set unloadPromptCanceled to true.
        if !confirmed {
            unload_prompt_canceled = true;
        }

        // FIXME: 5. Invoke WebDriver BiDi user prompt closed with document's relevant global object, "beforeunload",
        //           and true if unloadPromptCanceled is false or false otherwise.
    }

    // 7. Decrease document's unload counter by 1.
    core.decrement_unload_counter();
    invalidate_full_activity();

    // 8. Return (unloadPromptShown, unloadPromptCanceled).
    StepsToFireBeforeunloadResult {
        unload_prompt_shown,
        unload_prompt_canceled,
    }
}
