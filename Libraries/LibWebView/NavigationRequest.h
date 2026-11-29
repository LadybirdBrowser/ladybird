/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// What the UI process records of the environment of the source navigable's active document, which the fetch client
// names.
WEBVIEW_API NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> navigation_source_client_context(CanonicalNavigable const& source_navigable, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client);

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// The request of a navigation the UI process fetches. Its client is the environment the source snapshot params name,
// with the context the UI process recorded of it when it admitted the navigation.
WEBVIEW_API ErrorOr<NonnullRefPtr<Web::Fetch::Infrastructure::Request>> create_a_navigation_request(CanonicalNavigable const&, Web::HTML::NavigationPopulationRequest const&, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context);

// A reserved client of a navigation request: the new environment's id, and what fetching reads of it.
struct NavigationReservedClient {
    Web::HTML::EnvironmentId id;
    NonnullRefPtr<Web::Fetch::Infrastructure::ReservedClientContextSnapshot const> context;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// The reserved client of a navigation request of the navigable, for the request's current URL.
WEBVIEW_API NavigationReservedClient create_a_navigation_reserved_client(CanonicalNavigable const&, URL::URL const& current_url);

}
