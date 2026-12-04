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
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibURL/URL.h>
#include <LibWebCommon/ContentSecurityPolicy/RemoteViolationDirective.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/HTML/WorkerTypes.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// https://w3c.github.io/ServiceWorker/#update-algorithm
// The fetch of a job's script, which the Hub runs with the job's client as the fetch client: step 7 of Update
// for the script itself, with the steps of the perform the fetch hook that need no script. A cancelled fetch never
// completes.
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
    };

    struct Client {
        Web::HTML::SerializedEnvironmentSettingsObject settings;
        Optional<Web::HTML::CrossProcessId> navigable_id;
        Optional<Web::HTML::CrossProcessId> top_level_traversable_id;
        Function<void(Web::ContentSecurityPolicy::RemoteViolationDirective, u64 policy_index, URL::URL const& resource)> report_violation;
    };

    struct Script {
        NonnullRefPtr<Web::Fetch::Infrastructure::Response const> response;
        ByteBuffer body;
    };

    using Result = Variant<Script, Web::ServiceWorker::ServiceWorkerJobError>;

    ~ServiceWorkerScriptFetch();

    static NonnullRefPtr<ServiceWorkerScriptFetch> start(BrowsingSession&, Job, Client, Function<void(Result)> on_complete);
    void cancel();

private:
    ServiceWorkerScriptFetch(Job, Client, Function<void(Result)> on_complete);

    void process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation);
    void process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Optional<ByteBuffer> body_bytes);
    void report_violation(Web::ContentSecurityPolicy::RequestViolation const&);
    void complete(Result);

    Job m_job;
    Client m_client;
    RefPtr<FetchController> m_fetch;
    Function<void(Result)> m_on_complete;
    bool m_cancelled { false };
};

}
