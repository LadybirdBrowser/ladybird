/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Time.h>
#include <LibCore/MimeData.h>
#include <LibWebCommon/Loader/FileResponseHeaders.h>
#include <LibWebCommon/MimeSniff/Resource.h>

namespace Web {

static NonnullRefPtr<HTTP::HeaderList> make_response_headers(StringView mime_type, size_t content_length, Optional<time_t> const& modified_time)
{
    auto response_headers = HTTP::HeaderList::create({
        { "Access-Control-Allow-Origin"sv, "null"sv },
        { "Content-Type"sv, mime_type },
        { "Content-Length"sv, ByteString::number(content_length) },
    });

    if (modified_time.has_value()) {
        auto const datetime = AK::UnixDateTime::from_seconds_since_epoch(modified_time.value());
        response_headers->set({ "Last-Modified"sv, datetime.to_byte_string("%a, %d %b %Y %H:%M:%S GMT"sv, AK::UnixDateTime::LocalTime::No) });
    }

    return response_headers;
}

NonnullRefPtr<HTTP::HeaderList> response_headers_for_file(StringView path, ReadonlyBytes contents, Optional<time_t> const& modified_time)
{
    if (auto mime_type = Core::mime_type_from_filename(path); mime_type.has_value())
        return make_response_headers(*mime_type, contents.size(), modified_time);

    auto sniffed_type = MimeSniff::Resource::sniff(contents, { .sniffing_context = MimeSniff::SniffingContext::TextOrBinary });
    return make_response_headers(sniffed_type.essence(), contents.size(), modified_time);
}

NonnullRefPtr<HTTP::HeaderList> response_headers_for_resource(StringView path, size_t content_length, Optional<time_t> const& modified_time)
{
    return make_response_headers(Core::guess_mime_type_based_on_filename(path), content_length, modified_time);
}

}
