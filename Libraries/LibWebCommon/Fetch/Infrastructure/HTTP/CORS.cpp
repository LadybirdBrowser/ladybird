/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::Fetch::Infrastructure {

// https://fetch.spec.whatwg.org/#cors-unsafe-request-header-names
Vector<ByteString> get_cors_unsafe_header_names(HTTP::HeaderList const& headers)
{
    Vector<ReadonlyBytes> names;
    Vector<ReadonlyBytes> values;
    names.ensure_capacity(headers.headers().size());
    values.ensure_capacity(headers.headers().size());
    for (auto const& header : headers) {
        names.unchecked_append(header.name.bytes());
        values.unchecked_append(header.value.bytes());
    }

    Vector<ByteString> unsafe_names;
    FFI::fetch_get_cors_unsafe_header_names(names.span(), values.span(), &unsafe_names, [](void* context, ReadonlyBytes name) {
        static_cast<Vector<ByteString>*>(context)->append(ByteString { name });
    });
    return unsafe_names;
}

// https://fetch.spec.whatwg.org/#cors-safelisted-response-header-name
bool is_cors_safelisted_response_header_name(StringView header_name, ReadonlySpan<ReadonlyBytes> list)
{
    return FFI::fetch_is_cors_safelisted_response_header_name(header_name.bytes(), list);
}

}
