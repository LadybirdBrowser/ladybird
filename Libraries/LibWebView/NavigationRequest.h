/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/MixedContent/ProhibitsMixedSecurityContexts.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

Web::MixedContent::ProhibitsMixedSecurityContexts does_settings_prohibit_mixed_security_contexts(CanonicalNavigable const&, CanonicalDocument const&);

// What the UI process records of the environment of the source navigable's active document, which the fetch client
// names.
WEBVIEW_API NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> navigation_source_client_context(CanonicalNavigable const& source_navigable, Web::HTML::SerializedEnvironmentSettingsObject const& fetch_client);

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// The request of a navigation the UI process fetches. Its client is the environment the source snapshot params name,
// with the context the UI process recorded of it when it admitted the navigation.
WEBVIEW_API ErrorOr<NonnullRefPtr<Web::Fetch::Infrastructure::Request>> create_a_navigation_request(CanonicalNavigable const&, Web::HTML::NavigationPopulationRequest const&, RefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> source_client_context);

// A navigation's reserved client, from its creation until the environment settings object of a window takes it over.
// Its environment discarding steps run when nothing holds it any longer before that.
class WEBVIEW_API ReservedClientLifetime final : public RefCounted<ReservedClientLifetime> {
public:
    static NonnullRefPtr<ReservedClientLifetime> create(Web::HTML::EnvironmentId id) { return adopt_ref(*new ReservedClientLifetime(move(id))); }
    ~ReservedClientLifetime();

    Web::HTML::EnvironmentId const& id() const { return m_id; }

    void did_become_window() const;

    // Whether the id is that of a navigation's reserved client that no window's environment settings object has taken
    // over yet.
    static bool is_reserved(Web::HTML::EnvironmentId const&);

private:
    explicit ReservedClientLifetime(Web::HTML::EnvironmentId id);

    Web::HTML::EnvironmentId m_id;
    mutable bool m_became_window { false };
};

// A reserved client of a navigation request: the new environment's id, and what fetching reads of it.
struct NavigationReservedClient {
    Web::HTML::EnvironmentId id;
    NonnullRefPtr<Web::Fetch::Infrastructure::ReservedClientContextSnapshot const> context;
    NonnullRefPtr<ReservedClientLifetime const> lifetime;
};

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#create-navigation-params-by-fetching
// The reserved client of a navigation request of the navigable, for the request's current URL.
WEBVIEW_API NavigationReservedClient create_a_navigation_reserved_client(CanonicalNavigable const&, URL::URL const& current_url);

}
