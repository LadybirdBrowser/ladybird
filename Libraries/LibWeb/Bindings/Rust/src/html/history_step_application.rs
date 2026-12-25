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

//! Updating documents for history step application,
//! https://html.spec.whatwg.org/multipage/browsing-the-web.html#updating-the-document

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Value, Vm};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::html::navigable::UserNavigationInvolvement;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::current_high_resolution_time_of_node_document;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::dom::document::CppDocument;
use crate::dom::event::EventInit;
use crate::html::hash_change_event::{HashChangeEvent, HashChangeEventInit};
use crate::html::navigation::{navigation_of_window, navigation_type_from_u8};
use crate::html::navigation_activation::NavigationActivation;
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::navigation_type::NavigationType;
use crate::html::pop_state_event::{PopStateEvent, PopStateEventInit};
use crate::html::session_history_entry::SessionHistoryEntry;
use crate::html::structured_serialize::exports::structured_deserialize_storage_bytes;

unsafe extern "C" {
    /// The latest entry of the document, or null.
    fn web_dom_document_latest_entry(document: *mut c_void) -> *mut c_void;
    fn web_dom_document_set_latest_entry(document: *mut c_void, entry: *mut c_void);
    fn web_dom_document_set_url(document: *mut c_void, url: *const RustUrl);
    fn web_dom_document_restore_persisted_state(document: *mut c_void, entry: *mut c_void, suppress_scrolling: bool);
    fn web_dom_document_schedule_persisted_state_restoration_retry(document: *mut c_void, entry: *mut c_void);
    fn web_dom_document_invoke_webdriver_bidi_navigation_committed(document: *mut c_void);
    fn web_dom_document_is_ready_for_webdriver_bidi_scripts(document: *mut c_void);
    fn web_dom_run_content_scripts_whose_time_came(document: *mut c_void);
    fn web_dom_document_set_ready_to_run_scripts_unless_parser_start_is_held(document: *mut c_void);
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#latest-entry
fn latest_entry(document: &CppDocument) -> Option<SessionHistoryEntry> {
    // SAFETY: The Document is live, and LibWeb returns null or an entry that it keeps alive.
    unsafe {
        let entry = web_dom_document_latest_entry(document.as_ptr());
        (!entry.is_null()).then(|| SessionHistoryEntry::from_raw(entry))
    }
}

fn restore_persisted_state(document: &CppDocument, entry: &SessionHistoryEntry, suppress_scrolling: bool) {
    // SAFETY: The Document and the entry are live.
    unsafe { web_dom_document_restore_persisted_state(document.as_ptr(), entry.as_ptr(), suppress_scrolling) };
}

fn serialized(url: &Url) -> UsvString {
    UsvString::from_ascii(url.serialize(ExcludeFragment::No).as_bytes())
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#restore-the-history-object-state
fn restore_the_history_object_state(vm: &Vm, document: &CppDocument, entry: &SessionHistoryEntry) {
    // 1. Let targetRealm be document's relevant realm.
    let target_realm = document.relevant_settings_object().realm();

    with_call_context(vm, target_realm, |cx| {
        // 2. Let state be StructuredDeserialize(entry's classic history API state, targetRealm). If this throws an
        //    exception, catch it and let state be null.
        let state = with_temporary_execution_context(target_realm, || {
            entry.with_classic_history_api_state(|state| structured_deserialize_storage_bytes(cx, state))
        })
        .unwrap_or(Value::NULL);

        // 3. Set document's history object's state to state.
        document.history().set_state(state.into());
    });
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#update-document-for-history-step-application
#[allow(clippy::too_many_arguments, reason = "the parameters of the algorithm")]
fn update_document_for_history_step_application(
    vm: &Vm,
    document: &CppDocument,
    entry: SessionHistoryEntry,
    do_not_reactivate: bool,
    script_history_length: u64,
    script_history_index: u64,
    navigation_type: Option<NavigationType>,
    entries_for_navigation_api: Option<&[*mut c_void]>,
    previous_entry_for_activation: Option<SessionHistoryEntry>,
    previous_entry_for_activation_document_is_initial_about_blank: bool,
    initiator_origin: Option<&FfiOrigin>,
    user_involvement: Option<UserNavigationInvolvement>,
) {
    let cx = on_main_thread(vm);
    let latest_entry = latest_entry(document);

    // 1. Let documentIsNew be true if document's latest entry is null; otherwise false.
    let document_is_new = latest_entry.is_none();

    // 2. Let documentsEntryChanged be true if document's latest entry is not entry; otherwise false.
    let documents_entry_changed = latest_entry.as_ref() != Some(&entry);

    // 3. Set document's history object's index to scriptHistoryIndex.
    document.history().set_index(script_history_index);

    // 4. Set document's history object's length to scriptHistoryLength.
    document.history().set_length(script_history_length);

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
    // 5. Let scrollingBlockedInNewDocument be the result of getting the policy value for
    //    force-load-at-top for document.
    let scrolling_blocked_in_new_document = dom_bindings::force_load_at_top(cx, document.cell());
    let mut allow_text_directive_scroll = false;

    // 5. Let navigation be document's relevant global object's navigation API.
    let realm = document.relevant_settings_object().realm();
    let window = window_from_global_object(realm.global_object()).expect("the global object of a document is a Window");
    let navigation = navigation_of_window(vm, &window);

    // FIXME: 6. If stickyActivationToCarryOver is true, then set document's relevant global object's has sticky
    //           activation to true.

    // 7. If documentsEntryChanged is true:
    // NOTE: documentsEntryChanged can be false for one of two reasons: either we are restoring from bfcache,
    //       or we are asynchronously finishing up a synchronous navigation which already synchronously set document's
    //       latest entry. The doNotReactivate argument distinguishes between these two cases.
    if documents_entry_changed {
        // 1. Let oldURL be document's latest entry's URL.
        let old_url = latest_entry.as_ref().map(SessionHistoryEntry::url);

        // https://wicg.github.io/scroll-to-text-fragment/#applying-directives-to-a-document
        // 2. If document's latest entry's directive state is not entry's directive state then:
        let text_directive_state_changed = latest_entry
            .as_ref()
            .or(previous_entry_for_activation.as_ref())
            .is_none_or(|displayed_entry| !displayed_entry.shares_directive_state_with(&entry));
        if text_directive_state_changed {
            // 1. Let fragment directive be entry's directive state's value.
            // 2. Set document's pending text directives to the result of parsing fragment directive.
            dom_bindings::set_pending_text_directives(cx, document.cell(), &entry.fragment_directive());
        }

        // 2. Set document's latest entry to entry.
        // SAFETY: The Document and the entry are live.
        unsafe { web_dom_document_set_latest_entry(document.as_ptr(), entry.as_ptr()) };

        // 3. Restore the history object state given document and entry.
        restore_the_history_object_state(vm, document, &entry);

        // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
        // Check permission after applying the entry's directive state so the check sees this entry's pending
        // directives.
        if user_involvement.is_some() && text_directive_state_changed {
            // SAFETY: LibWeb lends the origin for the call.
            let initiator_origin = initiator_origin.map(|origin| unsafe { origin.to_origin() });
            allow_text_directive_scroll = dom_bindings::check_if_a_text_directive_can_be_scrolled(
                cx,
                document.cell(),
                initiator_origin.as_ref(),
                user_involvement,
            );
        }

        // A traversal can reactivate an existing Document with a different directive state. Unlike a newly-created
        // Document, it will not reach the parser-completion scrolling path, so retry it here.
        if !document_is_new && user_involvement.is_some() && text_directive_state_changed {
            dom_bindings::try_to_scroll_to_the_fragment(cx, document.cell(), allow_text_directive_scroll);
        }

        // 4. If documentIsNew is false:
        if let Some(old_url) = old_url {
            // NOTE: Not in the spec, but otherwise document's url won't be updated in case of a same-document
            //       back/forward navigation.
            let new_url = entry.url();
            let rust_url = RustUrl::from_url(&new_url);
            // SAFETY: The Document is live, and the URL is lent for the call.
            unsafe { web_dom_document_set_url(document.as_ptr(), &raw const rust_url) };

            // 1. Assert: navigationType is not null.
            let navigation_type = navigation_type.expect("navigationType is not null");

            // 2. Update the navigation API entries for a same-document navigation given navigation, entry, and
            //    navigationType.
            navigation.update_the_navigation_api_entries_for_a_same_document_navigation(
                vm,
                entry.clone(),
                navigation_type,
            );

            // 3. Fire an event named popstate at document's relevant global object, using PopStateEvent, with the state
            //    attribute initialized to document's history object's state and hasUAVisualTransition initialized to
            //    true if a visual transition, to display a cached rendered state of the latest entry, was done by the
            //    user agent.
            // FIXME: Initialise hasUAVisualTransition
            let pop_state_event = PopStateEvent::create(
                vm,
                current_high_resolution_time_of_node_document(document.cell()),
                &Utf16String::from_utf8("popstate"),
                PopStateEventInit {
                    parent: EventInit::default(),
                    state: document.history().stored_state(),
                    has_ua_visual_transition: false,
                },
            );
            window.as_event_target().dispatch_event(pop_state_event);

            // 4. Restore persisted state given entry.
            restore_persisted_state(document, &entry, false);

            // 5. If oldURL's fragment is not equal to entry's URL's fragment, then queue a global task on the DOM
            //    manipulation task source given document's relevant global object to fire an event named hashchange at
            //    document's relevant global object, using HashChangeEvent, with the oldURL attribute initialized to the
            //    serialization of oldURL and the newURL attribute initialized to the serialization of entry's URL.
            if old_url.fragment() != new_url.fragment() {
                let hash_change_event = HashChangeEvent::create(
                    vm,
                    current_high_resolution_time_of_node_document(document.cell()),
                    &Utf16String::from_utf8("hashchange"),
                    HashChangeEventInit {
                        parent: EventInit::default(),
                        old_url: serialized(&old_url),
                        new_url: serialized(&new_url),
                    },
                );
                queue_a_global_task(
                    vm,
                    realm.global_object(),
                    TaskSource::DOMManipulation,
                    (window.clone(), hash_change_event),
                    |_, (window, hash_change_event)| {
                        window.as_event_target().dispatch_event(hash_change_event);
                    },
                );
            }
        }
        // 5. Otherwise:
        else {
            // 1. Assert: entriesForNavigationAPI is given.
            let entries_for_navigation_api = entries_for_navigation_api.expect("entriesForNavigationAPI is given");

            // 2. Restore persisted state given entry.
            restore_persisted_state(document, &entry, scrolling_blocked_in_new_document);
            if !scrolling_blocked_in_new_document {
                // SAFETY: The Document and the entry are live.
                unsafe {
                    web_dom_document_schedule_persisted_state_restoration_retry(document.as_ptr(), entry.as_ptr());
                }
            }

            // 3. Initialize the navigation API entries for a new document given navigation, entriesForNavigationAPI,
            //    and entry.
            navigation.initialize_the_navigation_api_entries_for_a_new_document(vm, entries_for_navigation_api, &entry);
        }
    }

    // 8. If all the following are true:
    //    - previousEntryForActivation is given;
    //    - navigationType is non-null; and
    //    - navigationType is "reload" or previousEntryForActivation's document is not document,
    //    then:
    // AD-HOC: Skip this when navigation has entries and events disabled, since its current entry is then null and
    //         NavigationActivation's entry attribute is not nullable. This matches Chrome and Safari.
    if let Some(previous_entry_for_activation) = previous_entry_for_activation
        && let Some(navigation_type) = navigation_type
        && !navigation.has_entries_and_events_disabled()
        && (navigation_type == NavigationType::Reload || !previous_entry_for_activation.document_is(document))
    {
        // 1. If navigation's activation is null, then set navigation's activation to a new NavigationActivation object
        //    in navigation's relevant realm.
        // NB: This happens in steps 5 and 6, as a NavigationActivation is created with its entries and navigation type.

        // 2. Let previousEntryIndex be the result of getting the navigation API entry index of
        //    previousEntryForActivation within navigation.
        let previous_entry_index = navigation.get_the_navigation_api_entry_index(&previous_entry_for_activation);

        // 3. If previousEntryIndex is non-negative, then set activation's old entry to navigation's entry
        //    list[previousEntryIndex].
        let old_entry = if previous_entry_index >= 0 {
            Some(navigation.entry_at(previous_entry_index))
        }
        // 4. Otherwise, if all the following are true:
        //    - navigationType is "replace";
        //    - previousEntryForActivation's document state's origin is same origin with document's origin; and
        //    - previousEntryForActivation's document's is initial about:blank is false,
        //    then set activation's old entry to a new NavigationHistoryEntry in navigation's relevant realm, whose
        //    session history entry is previousEntryForActivation.
        else if navigation_type == NavigationType::Replace
            && previous_entry_for_activation.origin_is_same_origin_with(document)
            && !previous_entry_for_activation_document_is_initial_about_blank
        {
            Some(NavigationHistoryEntry::create(
                vm,
                &window,
                previous_entry_for_activation,
            ))
        } else {
            None
        };

        // 5. Set activation's new entry to navigation's current entry.
        // 6. Set activation's navigation type to navigationType.
        let current_entry = navigation
            .current_entry_of()
            .expect("a navigation with entries has a current entry");
        match navigation.activation_of() {
            Some(activation) => activation.set(old_entry, current_entry, navigation_type),
            None => navigation.set_activation(NavigationActivation::create(
                vm,
                old_entry,
                current_entry,
                navigation_type,
            )),
        }
    }

    // 9. If documentIsNew is true:
    if document_is_new {
        // FIXME: 1. Assert: document's during-loading navigation ID for WebDriver BiDi is not null.

        // 2. Invoke WebDriver BiDi navigation committed with navigable and a new WebDriver BiDi navigation status whose
        //    id is document's during-loading navigation ID for WebDriver BiDi, status is "committed", and url is
        //    document's URL.
        // SAFETY: The Document is live.
        unsafe { web_dom_document_invoke_webdriver_bidi_navigation_committed(document.as_ptr()) };

        // AD-HOC: WebDriver BiDi creates the document's realm, and runs its preload scripts, once the document is
        //         active in its navigable and before scripts may run for it.
        // SAFETY: The Document is live.
        unsafe { web_dom_document_is_ready_for_webdriver_bidi_scripts(document.as_ptr()) };

        // 3. Try to scroll to the fragment for document.
        // https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
        // If scrollingBlockedInNewDocument is false, try to scroll to the fragment for document.
        if !scrolling_blocked_in_new_document {
            dom_bindings::try_to_scroll_to_the_fragment(cx, document.cell(), allow_text_directive_scroll);
        }

        // AD-HOC: The content scripts of extensions that run at document_start run once the document is active and its
        //         history entry and navigation API entries are set up, before any script of the document.
        // SAFETY: The Document is live.
        unsafe { web_dom_run_content_scripts_whose_time_came(document.as_ptr()) };

        // 4. At this point scripts may run for the newly-created document document.
        // AD-HOC: Unless the embedder holds the parser start, until it releases it.
        // SAFETY: The Document is live.
        unsafe { web_dom_document_set_ready_to_run_scripts_unless_parser_start_is_held(document.as_ptr()) };
    }
    // 10. Otherwise, if documentsEntryChanged is false and doNotReactivate is false:
    // NOTE: This is for bfcache restoration
    else if !documents_entry_changed && !do_not_reactivate {
        // FIXME: 1. Assert: entriesForNavigationAPI is given.

        // FIXME: 2. Reactivate document given entry and entriesForNavigationAPI.
    }
}

// What follows is the interface of these algorithms for LibWeb's C++ code.

/// # Safety
///
/// `entry` must be a live HTML::SessionHistoryEntry, as must `previous_entry_for_activation` unless it is null and the
/// entries of `entries_for_navigation_api`.
#[allow(clippy::too_many_arguments, reason = "the parameters of the algorithm")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_update_document_for_history_step_application(
    document: &LentCppCell<cpp_class::Document>,
    entry: *mut c_void,
    do_not_reactivate: bool,
    script_history_length: u64,
    script_history_index: u64,
    navigation_type: Option<&u8>,
    entries_for_navigation_api: Option<&ak::Span<'_, *mut c_void>>,
    previous_entry_for_activation: *mut c_void,
    previous_entry_for_activation_document_is_initial_about_blank: bool,
    initiator_origin: Option<&FfiOrigin>,
    user_involvement: Option<&UserNavigationInvolvement>,
) {
    let vm = document.vm();
    // SAFETY: Guaranteed by the caller.
    let entry = unsafe { SessionHistoryEntry::from_raw(entry) };
    // SAFETY: Guaranteed by the caller.
    let previous_entry_for_activation = NonNull::new(previous_entry_for_activation)
        .map(|entry| unsafe { SessionHistoryEntry::from_raw(entry.as_ptr()) });
    update_document_for_history_step_application(
        vm,
        &CppDocument::from_lent(document),
        entry,
        do_not_reactivate,
        script_history_length,
        script_history_index,
        navigation_type.copied().map(navigation_type_from_u8),
        entries_for_navigation_api.map(|entries| entries.as_slice()),
        previous_entry_for_activation,
        previous_entry_for_activation_document_is_initial_about_blank,
        initiator_origin,
        user_involvement.copied(),
    );
}

/// # Safety
///
/// `entry` must be a live HTML::SessionHistoryEntry.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_restore_the_history_object_state(
    document: &LentCppCell<cpp_class::Document>,
    entry: *mut c_void,
) {
    // SAFETY: Guaranteed by the caller.
    let entry = unsafe { SessionHistoryEntry::from_raw(entry) };
    restore_the_history_object_state(document.vm(), &CppDocument::from_lent(document), &entry);
}
