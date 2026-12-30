/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/JsonArray.h>
#include <AK/JsonValue.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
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

Optional<URL::Origin> storage_key_origin_from_stored(StringView serialized_key)
{
    auto url = URL::Parser::basic_parse(serialized_key);
    if (!url.has_value())
        return {};
    auto key = Web::StorageAPI::obtain_a_storage_key(url->origin());
    if (!key.has_value())
        return {};
    return move(key->origin);
}

static ErrorOr<void> append_byte_string(ByteBuffer& bytes, ByteString const& byte_string)
{
    if (byte_string.length() > NumericLimits<u32>::max())
        return Error::from_string_literal("A byte string is too long to store");
    LittleEndian<u32> length = static_cast<u32>(byte_string.length());
    TRY(bytes.try_append(&length, sizeof(length)));
    TRY(bytes.try_append(byte_string.bytes()));
    return {};
}

static ErrorOr<ByteString> take_byte_string(ReadonlyBytes& bytes)
{
    if (bytes.size() < sizeof(u32))
        return Error::from_string_literal("A stored list of byte strings is cut short");
    LittleEndian<u32> length;
    __builtin_memcpy(&length, bytes.data(), sizeof(length));
    bytes = bytes.slice(sizeof(length));
    if (bytes.size() < length)
        return Error::from_string_literal("A stored list of byte strings is cut short");
    ByteString byte_string { bytes.trim(length) };
    bytes = bytes.slice(length);
    return byte_string;
}

ErrorOr<ByteBuffer> stored_byte_string_list(ReadonlySpan<ByteString> byte_strings)
{
    ByteBuffer bytes;
    for (auto const& byte_string : byte_strings)
        TRY(append_byte_string(bytes, byte_string));
    return bytes;
}

ErrorOr<Vector<ByteString>> byte_string_list_from_stored(ReadonlyBytes bytes)
{
    Vector<ByteString> byte_strings;
    while (!bytes.is_empty())
        byte_strings.append(TRY(take_byte_string(bytes)));
    return byte_strings;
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

String stored_url_list(ReadonlySpan<URL::URL> url_list)
{
    JsonArray array;
    for (auto const& url : url_list)
        array.must_append(JsonValue { url.serialize() });
    return array.serialized();
}

Optional<Vector<URL::URL>> url_list_from_stored(StringView stored)
{
    auto value = JsonValue::from_string(stored);
    if (value.is_error() || !value.value().is_array())
        return {};
    Vector<URL::URL> url_list;
    for (auto const& serialized_url : value.value().as_array().values()) {
        if (!serialized_url.is_string())
            return {};
        auto url = URL::Parser::basic_parse(serialized_url.as_string());
        if (!url.has_value())
            return {};
        url_list.append(url.release_value());
    }
    return url_list;
}

}
