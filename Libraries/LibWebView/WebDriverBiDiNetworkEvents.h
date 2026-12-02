/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonObject.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <AK/Weakable.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Engine/NetworkActivity.h>
#include <LibWebCommon/Fetch/Engine/NetworkInterception.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/WebDriver/BiDi.h>
#include <LibWebCommon/WebDriver/Error.h>
#include <LibWebView/Export.h>

namespace WebView {

// https://w3c.github.io/webdriver-bidi/#request-id
// The WebDriver BiDi state of a request. Fetch's internal request clones and redirects share it.
struct BiDiNetworkRequest final : public RefCounted<BiDiNetworkRequest> {
    String id;
    Web::HTML::CrossProcessId navigable_id;
    Optional<String> navigation;
    HashTable<u8> before_request_sent;
    HashTable<u8> response_started;
    HashTable<u8> completed;
    HashTable<u8> transferred;
    HashMap<u8, JsonObject> request_data;
};

// A fetch whose network activity WebDriver BiDi observes. Its owner answers the interceptions its engine offers.
class WEBVIEW_API BiDiObservedFetch final
    : public RefCounted<BiDiObservedFetch>
    , public Weakable<BiDiObservedFetch> {
public:
    struct Owner {
        // Answers the interception, once.
        Function<void(Web::Fetch::Engine::ContinuationId, Web::Fetch::Engine::NetworkDecision)> resolve_network_interception;
        // The time the fetch ended, or 0 while it has not.
        Function<double()> end_time;
        Function<void(double)> set_end_time;
    };

    static NonnullRefPtr<BiDiObservedFetch> create(Owner owner) { return adopt_ref(*new BiDiObservedFetch(move(owner))); }

    Owner const& owner() const { return m_owner; }

    // The state of the fetch's request, and of the requests of its CORS preflights.
    RefPtr<BiDiNetworkRequest> bidi_request;
    HashMap<Web::Fetch::Engine::CorsPreflightId, NonnullRefPtr<BiDiNetworkRequest>> bidi_cors_preflight_requests;

private:
    explicit BiDiObservedFetch(Owner owner)
        : m_owner(move(owner))
    {
    }

    Owner m_owner;
};

// The network activity observers of the fetches the UI process makes.
WEBVIEW_API Web::Fetch::Engine::NetworkActivityObservers& ui_process_network_activity_observers();

// What the fetches of the UI process observe and how they are configured for the session's state.
WEBVIEW_API void update_ui_process_network_activity_observers(Web::WebDriver::BiDiSessionState const&);

}
