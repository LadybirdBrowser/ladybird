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

//! Making documents active, and completely finishing their loading.

use libhttp_rust::cache::CacheMode;

use super::document_lifecycle::DocumentLifecycleOperation as Operation;
use super::document_lifecycle::{self, run};
use super::event_loop::task::TaskSource;
use super::event_loop::task::queue_a_global_task;
use super::navigable_container::content_navigable_completely_finished_loading;
use super::navigable_container::{node_navigable, report_container_state_of_child_navigables};
use super::the_end;
use super::title::document_title;
use super::window_hooks;
use crate::dom::devtools_changes;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::NodeRef;
use crate::html::document_followers;
use crate::stage::MayRunScript;
use crate::svg::animation::begin_timelines_once_loaded;

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-active
pub(crate) fn make_active(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // 1. Let window be document's relevant global object.
    let window = document
        .relevant_window()
        .expect("a document that is made active has a Window");
    document.document_core().set_window(window);

    // 2. Set document's browsing context's active document to document.
    document
        .document_core()
        .browsing_context()
        .expect("a document that is made active has a browsing context")
        .set_active_document(document);

    // 3. Set document's browsing context's WindowProxy's [[Window]] internal slot value to window.
    (window_hooks::hooks(main_thread).set_active_window)(document.cell(), window.cell());

    if let Some(navigable) = node_navigable(document) {
        run(main_thread, document, Operation::TellBrowserDocumentIsActiveInNavigable);
        if let Some(container) = navigable.container() {
            devtools_changes::note_children_changed(main_thread, container);
        }

        // NB: A document whose title element was parsed before it became active, such as an error page made from
        //     inline content, hasn't reported its title yet. It's reported in a task, after the page has learned of
        //     the new active document, which resets the title it shows.
        if navigable.is_top_level_traversable() {
            queue_a_global_task(
                main_thread,
                document,
                TaskSource::NavigationAndTraversal,
                |main_thread, document| {
                    let is_shown_by_page = node_navigable(document).is_some_and(|navigable| {
                        navigable.is_top_level_traversable() && navigable.active_document() == Some(document)
                    });
                    if is_shown_by_page && !document_title(main_thread, document).is_empty() {
                        hooks::document_title_changed(main_thread, document);
                    }
                },
            );
        }
    }

    // 4. Set window's relevant settings object's execution ready flag.
    run(main_thread, document, Operation::SetExecutionReadyFlag);

    let core = document.document_core();
    if core.needs_to_call_page_did_load().replace(false) {
        run(main_thread, document, Operation::ReportDeferredFinishedLoading);
    }
    if !core.observers_consider_document_fully_active().replace(true) {
        document_followers::document_became_active(main_thread, document);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_make_active(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    make_active(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#completely-finish-loading
pub(crate) fn completely_finish_loading(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let core = document.document_core();

    run(main_thread, document, Operation::ForgetNavigationFetch);

    // 2. Set document's completely loaded time to the current time.
    // AD-HOC: Set this unconditionally, even if the document has no navigable yet.
    //         In the async state machine, documents created during populate may complete
    //         loading before they are activated. The timestamp must still be recorded so
    //         that activate_history_entry can detect this and re-trigger the container
    //         notification steps.
    if !core.has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded) {
        core.set_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded, true);

        // NB: The requests of this document no longer use the cache mode of its navigation, and neither do the
        //     navigations of its child navigables, which a process that hosts one reads from its container's state.
        if core.navigation_cache_mode().get() != CacheMode::Default {
            report_container_state_of_child_navigables(main_thread, document);
        }

        the_end::stop_sharing_responses(document.cell());
    }

    begin_timelines_once_loaded(main_thread, document);

    let navigable = node_navigable(document);
    core.set_lifecycle_flag(DocumentLifecycleFlag::CompletelyLoadedIsDeferred, navigable.is_none());
    let Some(navigable) = navigable else {
        return;
    };

    run(main_thread, document, Operation::ReportHostedNavigableState);

    // 1. Assert: document's browsing context is non-null.
    assert!(core.has_browsing_context());

    // NOTE: See the end of shared_declarative_refresh_steps.
    core.active_refresh_timer.start();

    // 3. Let container be document's node navigable's container.
    let container = navigable.container();

    // NB: The container runs steps 4 and 5 where its document is: here, or in the process hosting the parent's
    //     document, reached through the UI process, which mirrors that the document is completely loaded.
    if let Some(container) = container {
        content_navigable_completely_finished_loading(main_thread, container);
    }

    (document_lifecycle::hooks(main_thread).did_completely_finish_loading)(document.cell());
    run(main_thread, document, Operation::ReportCompletelyFinishedLoading);
    run(main_thread, document, Operation::TellObserversDocumentCompletelyLoaded);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_completely_finish_loading(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    completely_finish_loading(&mut main_thread, document);
}
