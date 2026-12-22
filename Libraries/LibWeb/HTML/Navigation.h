/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/Bindings/NavigationType.h>
#include <LibWebCommon/HTML/HistoryHandlingBehavior.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-api-method-tracker
// The trackers are cells of the Rust implementation of the navigation API, which C++ code only passes along.
struct NavigationAPIMethodTracker : public GC::ForeignCell {
};

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigation-interface
// The state of the navigation API and its algorithms are in Bindings/Rust/src/html/navigation.rs.
class Navigation final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Navigation, navigation)

public:
    [[nodiscard]] static GC::Ref<Navigation> create(Window&);

    // Calls the callback with the session history entry of each of the entries, which are none if the navigation has
    // entries and events disabled.
    void for_each_entry(Function<void(SessionHistoryEntry&)> const&) const;

    bool has_entries_and_events_disabled() const;

    bool has_ongoing_navigate_event() const;
    void clear_ongoing_navigate_event_and_api_method_tracker();
    void abort_the_ongoing_navigation();

    bool suppress_normal_scroll_restoration_during_ongoing_navigation() const;
    void set_focus_changed_during_ongoing_navigation(bool);
    void set_was_initial_about_blank_opened();

    bool fire_a_traverse_navigate_event(SessionHistoryEntry& destination_she, UserNavigationInvolvement = UserNavigationInvolvement::None, Optional<CrossProcessId> paused_traversal_check_id = {});
    bool fire_a_push_replace_reload_navigate_event(
        NavigationType,
        URL::URL const& destination_url,
        bool is_same_document,
        UserNavigationInvolvement = UserNavigationInvolvement::None,
        GC::Ptr<DOM::Element> source_element = {},
        Optional<GC::RootVector<XHR::FormDataEntry>&> form_data_entry_list = {},
        Optional<StorageSerializationRecord> const& navigation_api_state = {},
        Optional<StorageSerializationRecord> const& classic_history_api_state = {},
        GC::Ptr<NavigationAPIMethodTracker> api_method_tracker = {});
    bool fire_a_download_request_navigate_event(URL::URL const& destination_url, UserNavigationInvolvement, GC::Ptr<DOM::Element> source_element, Utf16String const& filename);

    void initialize_the_navigation_api_entries_for_a_new_document(Vector<NonnullRefPtr<SessionHistoryEntry>> const& new_shes, SessionHistoryEntry& initial_she);
    void initialize_the_navigation_api_entries_for_reconstructed_session_history(Vector<NonnullRefPtr<SessionHistoryEntry>> const& new_shes, SessionHistoryEntry& initial_she);
    void update_the_navigation_api_entries_for_a_same_document_navigation(SessionHistoryEntry& destination_she, NavigationType);

    // Step 8 of https://html.spec.whatwg.org/multipage/browsing-the-web.html#update-document-for-history-step-application,
    // given that its conditions hold.
    void update_the_activation(SessionHistoryEntry& previous_entry_for_activation, NavigationType, bool previous_entry_for_activation_document_is_initial_about_blank);
};

HistoryHandlingBehavior to_history_handling_behavior(Bindings::NavigationHistoryBehavior);

}
