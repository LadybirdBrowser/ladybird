/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibFetch/Fetch/Engine/StartFetchInput.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>

namespace Web::Fetch::Infrastructure {

FetchParams::FetchParams(Optional<FetchControllerToken> controller_token, NonnullRefPtr<FetchControlBlock> control_block, NonnullRefPtr<Request> request, NonnullRefPtr<FetchTimingInfo> timing_info, NonnullRefPtr<LoaderConfigSnapshot const> loader_config)
    : m_request(move(request))
    , m_controller_token(controller_token)
    , m_control_block(move(control_block))
    , m_timing_info(move(timing_info))
    , m_loader_config(move(loader_config))
{
}

FetchParams::FetchParams(FetchParams const& params)
    : RefCounted()
    , m_request(params.m_request)
    , m_cross_origin_isolated_capability(params.m_cross_origin_isolated_capability)
    , m_controller_token(params.m_controller_token)
    , m_control_block(params.m_control_block)
    , m_timing_info(params.m_timing_info)
    , m_preloaded_response_candidate(params.m_preloaded_response_candidate)
    , m_has_response_body_transfer_lease(params.m_has_response_body_transfer_lease)
    , m_caller_processes_manual_redirects(params.m_caller_processes_manual_redirects)
    , m_caller_takes_body_from_blob_url_entry(params.m_caller_takes_body_from_blob_url_entry)
    , m_blob_url_entry(params.m_blob_url_entry)
    , m_loader_config(params.m_loader_config)
    , m_engine_record(params.m_engine_record)
    , m_cors_preflight_id(params.m_cors_preflight_id)
    , m_originating_page_id(params.m_originating_page_id)
{
}

NonnullRefPtr<FetchParams> FetchParams::create(Optional<FetchControllerToken> controller_token, NonnullRefPtr<FetchControlBlock> control_block, NonnullRefPtr<Request> request, NonnullRefPtr<FetchTimingInfo> timing_info, NonnullRefPtr<LoaderConfigSnapshot const> loader_config)
{
    return adopt_ref(*new FetchParams(controller_token, move(control_block), move(request), move(timing_info), move(loader_config)));
}

NonnullRefPtr<FetchParams> FetchParams::copy(FetchParams const& params)
{
    return adopt_ref(*new FetchParams(params));
}

FetchParams::~FetchParams() = default;

Engine::StartFetchInput FetchParams::start_fetch_input(Engine::FetchId fetch_id, RefPtr<Response> response, NonnullOwnPtr<Engine::EngineEventSink> event_sink, NonnullRefPtr<Engine::NetworkLoader> network_loader) const
{
    return Engine::StartFetchInput { {}, fetch_id, Engine::MainFetchInput { *this, move(response) }, move(event_sink), move(network_loader) };
}

void FetchParams::set_engine_record(NonnullRefPtr<Engine::FetchEngineRecord> engine_record) const
{
    m_engine_record = move(engine_record);
}

void FetchParams::set_body_transport(Engine::FetchBodyDeliveryGate::Transport& transport) const
{
    VERIFY(m_engine_record);
    if (is_cors_preflight())
        m_engine_record->set_cors_preflight_body_transport(transport);
    else
        m_engine_record->set_body_transport(transport);
}

void FetchParams::stop_body_transport(Engine::BodyStopReason reason) const
{
    if (!m_engine_record)
        return;
    if (is_cors_preflight())
        m_engine_record->stop_cors_preflight_body_transport();
    else
        m_engine_record->stop_body_transport(reason);
}

void FetchParams::discard_response_body(Response const& response, Engine::BodyStopReason reason) const
{
    response.release_request_transfer_lease();
    stop_body_transport(reason);
}

// https://fetch.spec.whatwg.org/#fetch-params-aborted
bool FetchParams::is_aborted() const
{
    return m_control_block->is_aborted();
}

// https://fetch.spec.whatwg.org/#fetch-params-canceled
bool FetchParams::is_canceled() const
{
    return m_control_block->is_canceled();
}

}
