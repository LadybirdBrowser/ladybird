/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Vector.h>
#include <LibHTTP/Header.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>

namespace WebView::ServiceWorkerStoredValues {

// SQLite's integers are signed. An id that the Hub gives stays far below 2^63.
inline i64 row_id(u64 id)
{
    return static_cast<i64>(id);
}

// An origin that a row has none of is stored as the empty string, which no origin serializes to.
String stored_origin(Optional<URL::Origin> const&);

// Only the serialization of a tuple origin is read.
Optional<URL::Origin> origin_from_stored(StringView);

// Storage keys use a tuple origin even when parsing a file URL gives an opaque origin.
Optional<URL::Origin> storage_key_origin_from_stored(StringView);

// A list of byte strings is stored as bytes, with the length of each item before it. The items need not be text.
ErrorOr<ByteBuffer> stored_byte_string_list(ReadonlySpan<ByteString>);
ErrorOr<Vector<ByteString>> byte_string_list_from_stored(ReadonlyBytes);

// A header list is stored as the length and the bytes of each name and value, which need not be text.
ErrorOr<ByteBuffer> stored_header_list(ReadonlySpan<HTTP::Header>);
ErrorOr<Vector<HTTP::Header>> header_list_from_stored(ReadonlyBytes);

String stored_url_list(ReadonlySpan<URL::URL>);
Optional<Vector<URL::URL>> url_list_from_stored(StringView);

}
