/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibHTTP/HTTP.h>
#include <LibHTTP/Header.h>
#include <LibHTTP/RustFFI.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTextCodec/Decoder.h>
#include <LibTextCodec/Encoder.h>

namespace HTTP {

Header Header::isomorphic_encode(StringView name, StringView value)
{
    return { TextCodec::isomorphic_encode(name), TextCodec::isomorphic_encode(value) };
}

Header Header::isomorphic_encode(StringView name, Utf16View value)
{
    return { TextCodec::isomorphic_encode(name), TextCodec::isomorphic_encode(value) };
}

static void append_byte_string_from_ffi(void* ctx, ReadonlyBytes bytes)
{
    static_cast<Vector<ByteString>*>(ctx)->append(ByteString { bytes });
}

static void append_string_from_ffi(void* ctx, ReadonlyBytes bytes)
{
    static_cast<Vector<String>*>(ctx)->append(String::from_utf8_without_validation(bytes));
}

// https://fetch.spec.whatwg.org/#extract-header-values
Optional<Vector<ByteString>> Header::extract_header_values() const
{
    Vector<ByteString> values;
    if (!FFI::http_extract_header_values(name.bytes(), value.bytes(), &values, append_byte_string_from_ffi))
        return {};
    return values;
}

// https://fetch.spec.whatwg.org/#header-name
bool is_header_name(StringView header_name)
{
    // A header name is a byte sequence that matches the field-name token production.
    return is_token(header_name);
}

// https://fetch.spec.whatwg.org/#header-value
bool is_header_value(StringView header_value)
{
    return FFI::http_is_header_value(header_value.bytes());
}

// https://fetch.spec.whatwg.org/#concept-header-value-normalize
StringView normalize_header_value(StringView potential_value)
{
    auto normalized = FFI::http_normalize_header_value(potential_value.bytes());
    if (normalized.length == 0)
        return {};
    return potential_value.substring_view(normalized.offset, normalized.length);
}

// https://fetch.spec.whatwg.org/#forbidden-header-name
bool is_forbidden_request_header(StringView name, StringView value)
{
    return FFI::http_is_forbidden_request_header(name.bytes(), value.bytes());
}

// https://fetch.spec.whatwg.org/#forbidden-response-header-name
bool is_forbidden_response_header_name(StringView header_name)
{
    return FFI::http_is_forbidden_response_header_name(header_name.bytes());
}

// https://fetch.spec.whatwg.org/#header-value-get-decode-and-split
Vector<String> get_decode_and_split_header_value(StringView value)
{
    Vector<String> values;
    FFI::http_get_decode_and_split_header_value(value.bytes(), &values, append_string_from_ffi);
    return values;
}

// https://fetch.spec.whatwg.org/#convert-header-names-to-a-sorted-lowercase-set
Vector<ByteString> convert_header_names_to_a_sorted_lowercase_set(ReadonlySpan<ByteString> header_names)
{
    Vector<ReadonlyBytes, 32> lent_header_names;
    lent_header_names.ensure_capacity(header_names.size());
    for (auto const& name : header_names)
        lent_header_names.unchecked_append(name.bytes());

    Vector<ByteString> header_names_set;
    FFI::http_convert_header_names_to_a_sorted_lowercase_set(lent_header_names.span(), &header_names_set, append_byte_string_from_ffi);
    return header_names_set;
}

// https://fetch.spec.whatwg.org/#build-a-content-range
ByteString build_content_range(u64 range_start, u64 range_end, u64 full_length)
{
    // 1. Let contentRange be `bytes `.
    // 2. Append rangeStart, serialized and isomorphic encoded, to contentRange.
    // 3. Append 0x2D (-) to contentRange.
    // 4. Append rangeEnd, serialized and isomorphic encoded to contentRange.
    // 5. Append 0x2F (/) to contentRange.
    // 6. Append fullLength, serialized and isomorphic encoded to contentRange.
    // 7. Return contentRange.
    return ByteString::formatted("bytes {}-{}/{}", range_start, range_end, full_length);
}

// https://fetch.spec.whatwg.org/#simple-range-header-value
Optional<RangeHeaderValue> parse_single_range_header_value(StringView value, bool allow_whitespace)
{
    auto range = FFI::http_parse_single_range_header_value(value.bytes(), allow_whitespace);
    if (!range.is_valid)
        return {};
    return RangeHeaderValue {
        range.has_start ? Optional<u64> { range.start } : Optional<u64> {},
        range.has_end ? Optional<u64> { range.end } : Optional<u64> {},
    };
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, HTTP::Header const& header)
{
    TRY(encoder.encode(header.name));
    TRY(encoder.encode(header.value));
    return {};
}

template<>
ErrorOr<HTTP::Header> decode(Decoder& decoder)
{
    auto name = TRY(decoder.decode<ByteString>());
    auto value = TRY(decoder.decode<ByteString>());
    return HTTP::Header { move(name), move(value) };
}

}
