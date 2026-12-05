/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerStoredValues.h>

namespace WebView::ServiceWorkerStoredValues {

String stored_origin(Optional<URL::Origin> const& origin)
{
    if (!origin.has_value())
        return {};
    return origin->serialize();
}

Optional<URL::Origin> origin_from_stored(StringView serialized_origin)
{
    auto url = URL::Parser::basic_parse(serialized_origin);
    if (!url.has_value())
        return {};
    auto origin = url->origin();
    if (origin.is_opaque())
        return {};
    return origin;
}

static ErrorOr<void> append_byte_string(ByteBuffer& bytes, ByteString const& byte_string)
{
    if (byte_string.length() > NumericLimits<u32>::max())
        return Error::from_string_literal("A header is too long to store");
    LittleEndian<u32> length = static_cast<u32>(byte_string.length());
    TRY(bytes.try_append(&length, sizeof(length)));
    TRY(bytes.try_append(byte_string.bytes()));
    return {};
}

static ErrorOr<ByteString> take_byte_string(ReadonlyBytes& bytes)
{
    if (bytes.size() < sizeof(u32))
        return Error::from_string_literal("A stored header list is cut short");
    LittleEndian<u32> length;
    __builtin_memcpy(&length, bytes.data(), sizeof(length));
    bytes = bytes.slice(sizeof(length));
    if (bytes.size() < length)
        return Error::from_string_literal("A stored header list is cut short");
    ByteString byte_string { bytes.trim(length) };
    bytes = bytes.slice(length);
    return byte_string;
}

ErrorOr<ByteBuffer> stored_header_list(ReadonlySpan<HTTP::Header> header_list)
{
    ByteBuffer bytes;
    for (auto const& header : header_list) {
        TRY(append_byte_string(bytes, header.name));
        TRY(append_byte_string(bytes, header.value));
    }
    return bytes;
}

ErrorOr<Vector<HTTP::Header>> header_list_from_stored(ReadonlyBytes bytes)
{
    Vector<HTTP::Header> header_list;
    while (!bytes.is_empty()) {
        auto name = TRY(take_byte_string(bytes));
        auto value = TRY(take_byte_string(bytes));
        header_list.append({ .name = move(name), .value = move(value) });
    }
    return header_list;
}

}
