/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Variant.h>
#include <AK/Weakable.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibFetch/Fetch/Engine/BodyPresentation.h>
#include <LibFetch/Fetch/Infrastructure/ClientContextSnapshot.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/HTML/WorkerTypes.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// A fetch that the Hub runs for Update, of the job's script or of a script that the newest worker imported. A
// cancelled fetch never completes.
class WEBVIEW_API ServiceWorkerScriptFetch
    : public RefCounted<ServiceWorkerScriptFetch>
    , public Weakable<ServiceWorkerScriptFetch> {
public:
    struct Job {
        URL::URL script_url;
        URL::URL scope_url;
        Web::HTML::WorkerType worker_type { Web::HTML::WorkerType::Classic };
        Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache { Web::ServiceWorker::ServiceWorkerUpdateViaCache::Imports };
        bool force_bypass_cache { false };
        bool has_newest_worker { false };
        bool registration_is_stale { false };
    };

    struct Client {
        NonnullRefPtr<Web::Fetch::Infrastructure::ClientContextSnapshot const> context;

        // A description of the client, of which the fetch reads only the policy container.
        Web::HTML::SerializedEnvironmentSettingsObject settings;

        Function<void(Web::ContentSecurityPolicy::RemoteViolationDirective, u64 policy_index, URL::URL const& resource)> report_violation;
    };

    struct Script {
        NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response;
        ByteBuffer body;
        bool is_cors_cross_origin { false };
    };

    using Result = Variant<Script, Web::ServiceWorker::ServiceWorkerJobError>;

    ~ServiceWorkerScriptFetch();

    static NonnullRefPtr<ServiceWorkerScriptFetch> start(BrowsingSession&, Job, Client, Function<void(Result)> on_complete);
    static NonnullRefPtr<ServiceWorkerScriptFetch> start_for_imported_script(BrowsingSession&, URL::URL import_url, Job, Client, Function<void(Result)> on_complete);

    void cancel();

    // The fetch completes as with a network error, if it has neither completed nor been cancelled.
    void stop();

private:
    enum class IsTopLevel : u8 {
        No,
        Yes,
    };

    ServiceWorkerScriptFetch(Job, Client, IsTopLevel, Function<void(Result)> on_complete);

    void start_fetching(BrowsingSession&, NonnullRefPtr<Web::Fetch::Infrastructure::Request>);

    void process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation);
    void read_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation);
    void process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Optional<ByteBuffer> body_bytes);
    void report_violation(Web::ContentSecurityPolicy::RequestViolation const&);
    void complete(Result);

    Job m_job;
    Client m_client;
    IsTopLevel m_is_top_level { IsTopLevel::Yes };
    bool m_blocked_by_content_security_policy { false };
    RefPtr<FetchController> m_fetch;
    Function<void(Result)> m_on_complete;
    bool m_cancelled { false };
};

}
