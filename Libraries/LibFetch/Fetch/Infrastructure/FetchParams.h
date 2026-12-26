/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/FetchBodyDeliveryGate.h>
#include <LibFetch/Fetch/Infrastructure/FetchControlBlock.h>
#include <LibFetch/Fetch/Infrastructure/FetchTimingInfo.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibGC/HoldsNoCellEdges.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Infrastructure/FetchControllerToken.h>
#include <LibWebCommon/FileAPI/SerializedBlobURLEntry.h>
#include <LibWebCommon/Loader/LoaderConfigSnapshot.h>
#include <LibWebCommon/Page/PageId.h>

namespace Web::Fetch::Engine {

class EngineEventSink;
class FetchEngineRecord;
class NetworkLoader;
struct StartFetchInput;

}

namespace Web::Fetch::Infrastructure {

// https://fetch.spec.whatwg.org/#fetch-params
class FETCH_API FetchParams
    : public RefCounted<FetchParams>
    , public Weakable<FetchParams> {
public:
    GC_HOLDS_NO_CELL_EDGES;

    struct PreloadedResponseCandidatePendingTag { };
    using PreloadedResponseCandidate = Variant<Empty, PreloadedResponseCandidatePendingTag, NonnullRefPtr<Response>>;

    [[nodiscard]] static NonnullRefPtr<FetchParams> create(Optional<FetchControllerToken>, NonnullRefPtr<FetchControlBlock>, NonnullRefPtr<Request>, NonnullRefPtr<FetchTimingInfo>, NonnullRefPtr<LoaderConfigSnapshot const>);
    [[nodiscard]] static NonnullRefPtr<FetchParams> copy(FetchParams const&);
    ~FetchParams();

    [[nodiscard]] NonnullRefPtr<Request> request() const { return m_request; }
    void set_request(NonnullRefPtr<Request> request) { m_request = move(request); }
    [[nodiscard]] Optional<FetchControllerToken> controller_token() const { return m_controller_token; }
    [[nodiscard]] FetchControlBlock& control_block() const { return *m_control_block; }
    [[nodiscard]] NonnullRefPtr<FetchTimingInfo> timing_info() const { return m_timing_info; }
    [[nodiscard]] LoaderConfig const& loader_config() const { return m_loader_config->config; }
    [[nodiscard]] NonnullRefPtr<LoaderConfigSnapshot const> const& loader_config_snapshot() const { return m_loader_config; }

    [[nodiscard]] HTML::CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability() const { return m_cross_origin_isolated_capability; }
    void set_cross_origin_isolated_capability(HTML::CanUseCrossOriginIsolatedAPIs cross_origin_isolated_capability) { m_cross_origin_isolated_capability = cross_origin_isolated_capability; }

    [[nodiscard]] PreloadedResponseCandidate& preloaded_response_candidate() { return m_preloaded_response_candidate; }
    [[nodiscard]] PreloadedResponseCandidate const& preloaded_response_candidate() const { return m_preloaded_response_candidate; }
    void set_preloaded_response_candidate(PreloadedResponseCandidate preloaded_response_candidate) const { m_preloaded_response_candidate = move(preloaded_response_candidate); }

    [[nodiscard]] bool is_aborted() const;
    [[nodiscard]] bool is_canceled() const;

    [[nodiscard]] bool has_response_body_transfer_lease() const { return m_has_response_body_transfer_lease; }
    void set_has_response_body_transfer_lease(bool value) { m_has_response_body_transfer_lease = value; }

    // Whether the fetch's caller processes the next manual redirect of the fetch's controller.
    [[nodiscard]] bool caller_processes_manual_redirects() const { return m_caller_processes_manual_redirects; }
    void set_caller_processes_manual_redirects(bool value) { m_caller_processes_manual_redirects = value; }

    [[nodiscard]] bool caller_takes_body_from_blob_url_entry() const { return m_caller_takes_body_from_blob_url_entry; }
    void set_caller_takes_body_from_blob_url_entry(bool value) { m_caller_takes_body_from_blob_url_entry = value; }

    [[nodiscard]] Optional<FileAPI::SerializedBlobURLEntry> const& blob_url_entry() const { return m_blob_url_entry; }
    void set_blob_url_entry(Optional<FileAPI::SerializedBlobURLEntry> blob_url_entry) { m_blob_url_entry = move(blob_url_entry); }

    [[nodiscard]] Engine::StartFetchInput start_fetch_input(Engine::FetchId, RefPtr<Response>, NonnullOwnPtr<Engine::EngineEventSink>, NonnullRefPtr<Engine::NetworkLoader>) const;

    // Set by the fetch engine when it runs main fetch's in-parallel steps, and shared with copies made after that. A
    // CORS preflight's fetch params share the record of the fetch the preflight is for.
    [[nodiscard]] Engine::FetchEngineRecord* engine_record() const { return m_engine_record; }
    void set_engine_record(NonnullRefPtr<Engine::FetchEngineRecord>) const;

    // The CORS preflight these fetch params are for, which runs under the controller of the fetch it is for.
    [[nodiscard]] bool is_cors_preflight() const { return m_cors_preflight_id.has_value(); }
    [[nodiscard]] Optional<Engine::CorsPreflightId> cors_preflight_id() const { return m_cors_preflight_id; }
    void set_cors_preflight_id(Engine::CorsPreflightId cors_preflight_id) { m_cors_preflight_id = cors_preflight_id; }

    // The page of the realm that started the fetch, which its network requests are made for, if it has a top-level
    // traversable.
    [[nodiscard]] Optional<PageId> originating_page_id() const { return m_originating_page_id; }
    void set_originating_page_id(Optional<PageId> page_id) { m_originating_page_id = page_id; }

    // The transport of the response body these fetch params receive, which the fetch's engine record keeps.
    void set_body_transport(Engine::FetchBodyDeliveryGate::Transport&) const;
    // Stops that transport, if there is one, without ending the fetch.
    void stop_body_transport(Engine::BodyStopReason = Engine::BodyStopReason::Stopped) const;

    // Ends the delivery of a response's body that the fetch will not read.
    void discard_response_body(Response const&, Engine::BodyStopReason = Engine::BodyStopReason::Stopped) const;

private:
    FetchParams(Optional<FetchControllerToken>, NonnullRefPtr<FetchControlBlock>, NonnullRefPtr<Request>, NonnullRefPtr<FetchTimingInfo>, NonnullRefPtr<LoaderConfigSnapshot const>);
    FetchParams(FetchParams const&);

    // https://fetch.spec.whatwg.org/#fetch-params-request
    // request
    //     A request.
    NonnullRefPtr<Request> m_request;

    // https://fetch.spec.whatwg.org/#fetch-params-cross-origin-isolated-capability
    // cross-origin isolated capability (default false)
    //     A boolean.
    HTML::CanUseCrossOriginIsolatedAPIs m_cross_origin_isolated_capability { HTML::CanUseCrossOriginIsolatedAPIs::No };

    // https://fetch.spec.whatwg.org/#fetch-params-controller
    // controller (default a new fetch controller)
    //     A fetch controller.
    Optional<FetchControllerToken> m_controller_token;
    NonnullRefPtr<FetchControlBlock> m_control_block;

    // https://fetch.spec.whatwg.org/#fetch-params-timing-info
    // timing info
    //     A fetch timing info.
    NonnullRefPtr<FetchTimingInfo> m_timing_info;

    // https://fetch.spec.whatwg.org/#fetch-params-preloaded-response-candidate
    // preloaded response candidate (default null)
    //     Null, "pending", or a response.
    mutable PreloadedResponseCandidate m_preloaded_response_candidate;

    // Non-spec process integration: a navigation response is retained while the UI process selects its document host.
    bool m_has_response_body_transfer_lease { false };

    bool m_caller_processes_manual_redirects { false };

    bool m_caller_takes_body_from_blob_url_entry { false };

    // The blob URL entry of the request's URL, when that is a blob: URL, as it was when the fetch started.
    Optional<FileAPI::SerializedBlobURLEntry> m_blob_url_entry;

    // The loader configuration as it was when the fetch started.
    NonnullRefPtr<LoaderConfigSnapshot const> m_loader_config;

    mutable RefPtr<Engine::FetchEngineRecord> m_engine_record;

    Optional<Engine::CorsPreflightId> m_cors_preflight_id;

    Optional<PageId> m_originating_page_id;
};

}
