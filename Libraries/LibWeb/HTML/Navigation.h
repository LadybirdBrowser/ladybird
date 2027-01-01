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
#include <LibWebCommon/Bindings/Navigation.h>
#include <LibWebCommon/HTML/SessionHistoryEntryIdentity.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>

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
    // Calls the callback with the session history entry of each of the entries, which are none if the navigation has
    // entries and events disabled.
    void for_each_entry(Function<void(SessionHistoryEntry&)> const&) const;

    bool has_entries_and_events_disabled() const;

    void clear_ongoing_navigate_event_and_api_method_tracker();

    bool fire_a_traverse_navigate_event(SessionHistoryEntry& destination_she, UserNavigationInvolvement);

    void initialize_the_navigation_api_entries_for_reconstructed_session_history(Vector<NonnullRefPtr<SessionHistoryEntry>> const& new_shes, SessionHistoryEntry& initial_she);

    // Removes the entries before the one for the session history entry, if the navigation has one, and tells them so.
    void dispose_entries_before(SessionHistoryEntryIdentity const&);
};

}
