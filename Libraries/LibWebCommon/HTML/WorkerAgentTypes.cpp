/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::WorkerAgentStartRequest const& request)
{
    TRY(encoder.encode(request.url));
    TRY(encoder.encode(request.agent_type));
    TRY(encoder.encode(request.type));
    TRY(encoder.encode(request.credentials));
    TRY(encoder.encode(request.name));
    TRY(encoder.encode(request.extended_lifetime));
    TRY(encoder.encode(request.outside_port));
    TRY(encoder.encode(request.outside_settings));
    TRY(encoder.encode(request.owner_token));
    return {};
}

template<>
ErrorOr<Web::HTML::WorkerAgentStartRequest> decode(Decoder& decoder)
{
    return Web::HTML::WorkerAgentStartRequest {
        .url = TRY(decoder.decode<URL::URL>()),
        .agent_type = TRY(decoder.decode<Web::HTML::AgentType>()),
        .type = TRY(decoder.decode<Web::HTML::WorkerType>()),
        .credentials = TRY(decoder.decode<Web::HTML::RequestCredentials>()),
        .name = TRY(decoder.decode<String>()),
        .extended_lifetime = TRY(decoder.decode<bool>()),
        .outside_port = TRY(decoder.decode<Web::HTML::TransferDataEncoder>()),
        .outside_settings = TRY(decoder.decode<Web::HTML::HostedEnvironmentSettings>()),
        .owner_token = TRY(decoder.decode<Web::HTML::WorkerAgentOwnerToken>()),
    };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Web::HTML::WorkerScriptResponse const& response)
{
    TRY(encoder.encode(response.url));
    TRY(encoder.encode(response.status));
    TRY(encoder.encode(response.header_list));
    TRY(encoder.encode(response.body));
    return {};
}

template<>
ErrorOr<Web::HTML::WorkerScriptResponse> decode(Decoder& decoder)
{
    return Web::HTML::WorkerScriptResponse {
        .url = TRY(decoder.decode<URL::URL>()),
        .status = TRY(decoder.decode<u16>()),
        .header_list = TRY(decoder.decode<Vector<HTTP::Header>>()),
        .body = TRY(decoder.decode<Web::HTML::WorkerScriptBody>()),
    };
}

}
