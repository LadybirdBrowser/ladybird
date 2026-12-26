/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Weakable.h>
#include <LibFetch/ContentSecurityPolicy/RequestViolation.h>
#include <LibFetch/Fetch/Engine/BodyPresentation.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibRequests/Forward.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/ServiceWorkerRegistry.h>

namespace WebView {

class WEBVIEW_API SharedWorkerScriptFetch
    : public RefCounted<SharedWorkerScriptFetch>
    , public Weakable<SharedWorkerScriptFetch> {
public:
    struct Callbacks {
        Function<void(u64 policy_index, String effective_directive, URL::URL resource)> report_violation;
        Function<void(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Optional<Web::HTML::WorkerScriptBody> body_bytes)> process_response_consume_body;
    };

    static NonnullRefPtr<SharedWorkerScriptFetch> start(BrowsingSession&, WebWorkerClient&, NonnullRefPtr<Web::Fetch::Infrastructure::Request>, Callbacks);
    ~SharedWorkerScriptFetch();

    void cancel();

private:
    SharedWorkerScriptFetch(BrowsingSession&, WebWorkerClient&, Callbacks);

    void handle_fetch(Web::Fetch::Infrastructure::Request const&, Function<void(RefPtr<Web::Fetch::Infrastructure::Response>)> on_complete);
    void process_response(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Web::Fetch::Engine::LocalBodyPresentation);
    void process_response_consume_body(NonnullRefPtr<Web::Fetch::Infrastructure::Response const>, Optional<Web::HTML::WorkerScriptBody> body_bytes);
    void report_violation(Web::ContentSecurityPolicy::RequestViolation const&);

    WeakPtr<BrowsingSession> m_session;
    NonnullRefPtr<WebWorkerClient> m_worker;
    Callbacks m_callbacks;
    RefPtr<FetchController> m_fetch;
    Optional<ServiceWorkerRegistry::HubFetchEventId> m_fetch_event;
    Optional<IPC::ChannelEnd<ServiceWorkerResponseBodySinkEndpoint>> m_service_worker_response_body;
    RefPtr<Requests::Request> m_leased_request;
    bool m_cancelled { false };
};

}
