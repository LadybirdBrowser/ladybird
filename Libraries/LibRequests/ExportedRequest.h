/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibHTTP/Header.h>
#include <LibHTTP/NetworkIsolationKey.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>
#include <LibRequests/RequestTimingInfo.h>
#include <LibURL/URL.h>

namespace Requests {

// A response moving between RequestServers.
struct ExportedRequest {
    // The body pipe streams the body; the status pipe receives the final transfer outcome. Closing the status pipe tells
    // the exporter that nobody is waiting for the response.
    struct StreamedBody {
        IPC::File body;
        IPC::File status;
    };

    // A complete response from the disk cache, as the file that holds its body.
    struct BodyFile {
        IPC::File file;
        u64 offset { 0 };
        u64 size { 0 };
        RequestTimingInfo timing_info;
    };

    Optional<HTTP::NetworkIsolationKey> network_isolation_key;
    URL::URL url;
    ByteString method;
    Vector<HTTP::Header> request_headers;
    UnixDateTime request_start_time;

    Optional<u32> status_code;
    Optional<String> reason_phrase;
    Vector<HTTP::Header> response_headers;

    // The exporter could only reach the server through a certificate exception, so the response must not be cached.
    bool may_rely_on_certificate_exception { false };

    // A webRequest listener of an extension changed the request or the response, so the response must not be cached.
    bool is_changed_by_extension { false };

    // The request sent stored HTTP authentication credentials, so a response that varies on `Authorization` must not
    // be cached.
    bool sent_stored_authorization { false };

    Variant<StreamedBody, BodyFile> body;
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Requests::ExportedRequest::StreamedBody const&);

template<>
ErrorOr<Requests::ExportedRequest::StreamedBody> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, Requests::ExportedRequest::BodyFile const&);

template<>
ErrorOr<Requests::ExportedRequest::BodyFile> decode(Decoder&);

template<>
ErrorOr<void> encode(Encoder&, Requests::ExportedRequest const&);

template<>
ErrorOr<Requests::ExportedRequest> decode(Decoder&);

}
