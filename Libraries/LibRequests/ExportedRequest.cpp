/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibRequests/ExportedRequest.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Requests::ExportedRequest::StreamedBody const& body)
{
    TRY(encoder.encode(body.body));
    TRY(encoder.encode(body.status));
    return {};
}

template<>
ErrorOr<Requests::ExportedRequest::StreamedBody> decode(Decoder& decoder)
{
    auto body = TRY(decoder.decode<IPC::File>());
    auto status = TRY(decoder.decode<IPC::File>());
    return Requests::ExportedRequest::StreamedBody { move(body), move(status) };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Requests::ExportedRequest::BodyFile const& body)
{
    TRY(encoder.encode(body.file));
    TRY(encoder.encode(body.offset));
    TRY(encoder.encode(body.size));
    TRY(encoder.encode(body.timing_info));
    return {};
}

template<>
ErrorOr<Requests::ExportedRequest::BodyFile> decode(Decoder& decoder)
{
    auto file = TRY(decoder.decode<IPC::File>());
    auto offset = TRY(decoder.decode<u64>());
    auto size = TRY(decoder.decode<u64>());
    auto timing_info = TRY(decoder.decode<Requests::RequestTimingInfo>());
    return Requests::ExportedRequest::BodyFile { move(file), offset, size, timing_info };
}

template<>
ErrorOr<void> encode(Encoder& encoder, Requests::ExportedRequest const& request)
{
    TRY(encoder.encode(request.network_isolation_key));
    TRY(encoder.encode(request.url));
    TRY(encoder.encode(request.method));
    TRY(encoder.encode(request.request_headers));
    TRY(encoder.encode(request.request_start_time));
    TRY(encoder.encode(request.status_code));
    TRY(encoder.encode(request.reason_phrase));
    TRY(encoder.encode(request.response_headers));
    TRY(encoder.encode(request.may_rely_on_certificate_exception));
    TRY(encoder.encode(request.is_changed_by_extension));
    TRY(encoder.encode(request.sent_stored_authorization));
    TRY(encoder.encode(request.body));
    return {};
}

template<>
ErrorOr<Requests::ExportedRequest> decode(Decoder& decoder)
{
    auto network_isolation_key = TRY(decoder.decode<Optional<HTTP::NetworkIsolationKey>>());
    auto url = TRY(decoder.decode<URL::URL>());
    auto method = TRY(decoder.decode<ByteString>());
    auto request_headers = TRY(decoder.decode<Vector<HTTP::Header>>());
    auto request_start_time = TRY(decoder.decode<UnixDateTime>());
    auto status_code = TRY(decoder.decode<Optional<u32>>());
    auto reason_phrase = TRY(decoder.decode<Optional<String>>());
    auto response_headers = TRY(decoder.decode<Vector<HTTP::Header>>());
    auto may_rely_on_certificate_exception = TRY(decoder.decode<bool>());
    auto is_changed_by_extension = TRY(decoder.decode<bool>());
    auto sent_stored_authorization = TRY(decoder.decode<bool>());
    auto body = TRY((decoder.decode<Variant<Requests::ExportedRequest::StreamedBody, Requests::ExportedRequest::BodyFile>>()));
    return Requests::ExportedRequest {
        .network_isolation_key = move(network_isolation_key),
        .url = move(url),
        .method = move(method),
        .request_headers = move(request_headers),
        .request_start_time = request_start_time,
        .status_code = status_code,
        .reason_phrase = move(reason_phrase),
        .response_headers = move(response_headers),
        .may_rely_on_certificate_exception = may_rely_on_certificate_exception,
        .is_changed_by_extension = is_changed_by_extension,
        .sent_stored_authorization = sent_stored_authorization,
        .body = move(body),
    };
}

}
