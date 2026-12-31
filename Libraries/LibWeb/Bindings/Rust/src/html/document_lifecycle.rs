/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the bindings do as a document is hidden, shown, unloaded or destroyed. Rust/src/html/document_lifecycle.rs runs
//! the steps of the specification.

use core::ffi::c_void;
use libweb_rust::dom::bindings::ScriptHook;

use libjs_rust::api::Vm;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::fullscreen::fully_exit_fullscreen_of_document;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::document_lifecycle::DocumentLifecycleHooks;

use super::event_source::EventSource;
use super::message_port::MessagePort;
use super::timers;
use super::window_or_worker_global_scope::clear_objects_with_pending_activity;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{
    realm_of_node_document, settings_object_of_node_document, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::media_session::active_media_session;
use crate::page::state::PageState;
use crate::page::{find_in_page, notifications, translation};
use crate::web_sockets::web_socket::WebSocket;
use crate::{indexed_db, picture_in_picture, pointer_lock, resize_observer, web_locks, web_rtc};

unsafe extern "C" {
    /// https://w3c.github.io/FileAPI/#lifeTime
    fn web_file_api_run_unloading_cleanup_steps(document: *mut c_void);
    /// Releases the locks of the files that the document took, unless its window goes on with another document.
    fn web_file_system_run_unloading_cleanup_steps(document: *mut c_void);
    /// https://w3c.github.io/webdriver-bidi/#event-script-realmDestroyed
    fn web_webdriver_bidi_unloading_document_cleanup_steps(document: *mut c_void);
}

pub(crate) const HOOKS: DocumentLifecycleHooks = DocumentLifecycleHooks {
    did_completely_finish_loading: |document| {
        let vm = Vm::of_this_thread();
        translation::did_completely_load_document(vm, &document_of(vm, document));
    },
    leave_media_session: ScriptHook::new(|document| {
        let vm = Vm::of_this_thread();
        active_media_session::document_became_inactive(vm, &document_of(vm, document));
    }),
    stop_activity: ScriptHook::new(|document| {
        let vm = Vm::of_this_thread();
        let document = document_of(vm, document);
        notifications::abandon_notifications_of(vm, &document);
        find_in_page::forget_document(&document);
    }),
    make_disappear_all_web_sockets: ScriptHook::new(|document| {
        WebSocket::make_disappear_all(Vm::of_this_thread(), realm_of_node_document(document))
    }),
    forcibly_close_all_event_sources: ScriptHook::new(|document| {
        EventSource::forcibly_close_all(Vm::of_this_thread(), realm_of_node_document(document));
    }),
    clear_map_of_active_timers: |document| {
        timers::clear_map_of_active_timers(Vm::of_this_thread(), &settings_object_of_node_document(document));
    },
    close_connections: ScriptHook::new(|document| {
        let vm = Vm::of_this_thread();
        let settings_object = settings_object_of_node_document(document);
        indexed_db::remote::close_all_connections(vm, settings_object.realm());
        web_rtc::agent::close_peer_connections(vm, &settings_object);
    }),
    clear_objects_with_pending_activity: |document| {
        clear_objects_with_pending_activity(Vm::of_this_thread(), realm_of_node_document(document));
    },
    run_unloading_cleanup_steps_of_other_specifications: ScriptHook::new(
        run_unloading_cleanup_steps_of_other_specifications,
    ),
    disentangle_ports: |document| {
        let vm = Vm::of_this_thread();
        if let Some(window) = window_of(&document_of(vm, document)) {
            MessagePort::disentangle_ports_of_realm(vm, window.realm());
        }
    },
    tell_resize_observers_document_was_destroyed: |document| {
        let vm = Vm::of_this_thread();
        resize_observer::document_resize_observers::document_was_destroyed(vm, &document_of(vm, document));
    },
    run_view_transition_page_visibility_change_steps: ScriptHook::new(|document| {
        let vm = Vm::of_this_thread();
        document_of(vm, document).view_transition_page_visibility_change_steps(vm);
    }),
    run_page_visibility_change_steps_for_timers: ScriptHook::new(|document| {
        let vm = Vm::of_this_thread();
        if let Some(window) = window_of(&document_of(vm, document)) {
            timers::document_visibility_state_changed(vm, &window);
        }
    }),
};

/// The Window of the document, unless that is now the Window of another document.
fn window_of(document: &CppDocument) -> Option<CppWindow> {
    document
        .window()
        .filter(|window| window.associated_document().as_ptr() == document.as_ptr())
}

fn run_unloading_cleanup_steps_of_other_specifications(node: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, node);

    // SAFETY: The document is live.
    unsafe { web_file_api_run_unloading_cleanup_steps(document.as_ptr()) };

    with_temporary_execution_context_and_callbacks(realm_of_node_document(node), || {
        fully_exit_fullscreen_of_document(on_main_thread(vm), node);
    });

    pointer_lock::unloading_cleanup_steps(vm, PageState::of_document(&document).client.id(), DomNode::from(node));

    // SAFETY: The document is live.
    unsafe { web_file_system_run_unloading_cleanup_steps(document.as_ptr()) };

    picture_in_picture::picture_in_picture_controller::run_unloading_cleanup_steps(vm, &document);

    // Whenever the unloading document cleanup steps run with a document, terminate remaining locks and requests with
    // its agent.
    // NB: The documents of this process share one agent, so this terminates the locks and requests of the document's
    //     environment only. A window that another document takes over keeps its environment, and so its locks.
    if let Some(window) = window_of(&document)
        && !dom_bindings::document_window_is_taken_over_after_unload(on_main_thread(vm), node)
    {
        web_locks::abstract_operations::terminate_remaining_locks_and_requests_of_client(
            vm,
            &window.relevant_settings_object(),
        );
    }

    // https://w3c.github.io/mediacapture-main/#dfn-stop-all-sources
    // The User Agent MUST stop all sources of a globalObject in the following conditions:
    // 1. If globalObject is a Window object and the unloading document cleanup steps are executed for its associated
    //    document.
    if let Some(window) = document.window() {
        window.state().stop_all_media_sources();
    }

    // SAFETY: The document is live.
    unsafe { web_webdriver_bidi_unloading_document_cleanup_steps(document.as_ptr()) };
}

/// Runs the steps that a worker closes with, given the settings object of its global scope, for C++.
/// https://whatpr.org/html/12837/workers.html#run-a-worker-from-a-main-script-response
#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_closing_steps_of_worker(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings_object.vm();
    let settings_object = CppEnvironmentSettingsObject::from_lent(settings_object);

    // 16. Clear the worker global scope's map of active timers.
    timers::clear_map_of_active_timers(vm, &settings_object);

    // NB: The connection of an EventSource goes with the worker.
    EventSource::forcibly_close_all(vm, settings_object.realm());

    // 17. Disentangle all the ports in the list of the worker's ports.
    MessagePort::disentangle_ports_of_realm(vm, settings_object.realm());
}
