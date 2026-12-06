/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibHTTP/Header.h>
#include <LibHTTP/HeaderList.h>
#include <LibWeb/Fetch/Headers.h>

namespace Web::Fetch {

extern "C" {
// Declared in Bindings/Rust/src/fetch/infrastructure/http/header_list.rs.
HTTP::HeaderList* web_fetch_header_list_create();
void web_fetch_header_list_unref(HTTP::HeaderList*);
bool web_fetch_header_list_contains(HTTP::HeaderList const*, ReadonlyBytes name);
bool web_fetch_header_list_get(HTTP::HeaderList const*, ReadonlyBytes name, void* bytes, void (*on_bytes)(void*, ReadonlyBytes));
void web_fetch_header_list_for_each_value(HTTP::HeaderList const*, ReadonlyBytes name, void* values, void (*on_value)(void*, ReadonlyBytes));
void web_fetch_header_list_append(HTTP::HeaderList*, ReadonlyBytes name, ReadonlyBytes value);
void web_fetch_header_list_delete(HTTP::HeaderList*, ReadonlyBytes name);
void web_fetch_header_list_set(HTTP::HeaderList*, ReadonlyBytes name, ReadonlyBytes value);
void web_fetch_header_list_sort_and_combine(HTTP::HeaderList const*, void* headers, void (*on_header)(void*, ReadonlyBytes name, ReadonlyBytes value));
HTTP::HeaderList* web_fetch_header_list_take(HTTP::HeaderList*);
void web_fetch_header_list_clear(HTTP::HeaderList*);
bool web_fetch_header_list_for_each(HTTP::HeaderList const*, void* context, bool (*on_header)(void*, ReadonlyBytes name, ReadonlyBytes value));

// Declared in Bindings/Rust/src/fetch/headers.rs.
bool web_fetch_is_forbidden_request_header(ReadonlyBytes name, ReadonlyBytes value);
bool web_fetch_is_forbidden_response_header_name(ReadonlyBytes name);
bool web_fetch_is_no_cors_safelisted_request_header_name(ReadonlyBytes name);
bool web_fetch_is_privileged_no_cors_request_header_name(ReadonlyBytes name);
bool web_fetch_is_no_cors_safelisted_request_header(ReadonlyBytes name, ReadonlyBytes value);
bool web_fetch_is_cors_safelisted_request_header(ReadonlyBytes name, ReadonlyBytes value);
}

HTTP::HeaderList* web_fetch_header_list_create()
{
    return &HTTP::HeaderList::create().leak_ref();
}

void web_fetch_header_list_unref(HTTP::HeaderList* header_list)
{
    header_list->unref();
}

bool web_fetch_header_list_contains(HTTP::HeaderList const* header_list, ReadonlyBytes name)
{
    return header_list->contains(StringView { name });
}

bool web_fetch_header_list_get(HTTP::HeaderList const* header_list, ReadonlyBytes name, void* bytes, void (*on_bytes)(void*, ReadonlyBytes))
{
    auto value = header_list->get(StringView { name });
    if (!value.has_value())
        return false;
    on_bytes(bytes, value->bytes());
    return true;
}

void web_fetch_header_list_for_each_value(HTTP::HeaderList const* header_list, ReadonlyBytes name, void* values, void (*on_value)(void*, ReadonlyBytes))
{
    header_list->for_each_header_value(StringView { name }, [&](ByteString const& value) {
        on_value(values, value.bytes());
        return IterationDecision::Continue;
    });
}

void web_fetch_header_list_append(HTTP::HeaderList* header_list, ReadonlyBytes name, ReadonlyBytes value)
{
    header_list->append({ ByteString { name }, ByteString { value } });
}

void web_fetch_header_list_delete(HTTP::HeaderList* header_list, ReadonlyBytes name)
{
    header_list->delete_(StringView { name });
}

void web_fetch_header_list_set(HTTP::HeaderList* header_list, ReadonlyBytes name, ReadonlyBytes value)
{
    header_list->set({ ByteString { name }, ByteString { value } });
}

void web_fetch_header_list_sort_and_combine(HTTP::HeaderList const* header_list, void* headers, void (*on_header)(void*, ReadonlyBytes name, ReadonlyBytes value))
{
    for (auto const& header : header_list->sort_and_combine())
        on_header(headers, header.name.bytes(), header.value.bytes());
}

// A new header list with the headers of the header list, which this empties.
HTTP::HeaderList* web_fetch_header_list_take(HTTP::HeaderList* header_list)
{
    auto taken = HTTP::HeaderList::create(header_list->headers());
    header_list->clear();
    return &taken.leak_ref();
}

void web_fetch_header_list_clear(HTTP::HeaderList* header_list)
{
    header_list->clear();
}

// Calls on_header with each header, until it returns false. Returns whether it got every header.
bool web_fetch_header_list_for_each(HTTP::HeaderList const* header_list, void* context, bool (*on_header)(void*, ReadonlyBytes name, ReadonlyBytes value))
{
    for (auto const& header : *header_list) {
        if (!on_header(context, header.name.bytes(), header.value.bytes()))
            return false;
    }
    return true;
}

bool web_fetch_is_forbidden_request_header(ReadonlyBytes name, ReadonlyBytes value)
{
    return HTTP::is_forbidden_request_header(StringView { name }, StringView { value });
}

bool web_fetch_is_forbidden_response_header_name(ReadonlyBytes name)
{
    return HTTP::is_forbidden_response_header_name(StringView { name });
}

bool web_fetch_is_no_cors_safelisted_request_header_name(ReadonlyBytes name)
{
    return Infrastructure::is_no_cors_safelisted_request_header_name(StringView { name });
}

bool web_fetch_is_privileged_no_cors_request_header_name(ReadonlyBytes name)
{
    return Infrastructure::is_privileged_no_cors_request_header_name(StringView { name });
}

bool web_fetch_is_no_cors_safelisted_request_header(ReadonlyBytes name, ReadonlyBytes value)
{
    return Infrastructure::is_no_cors_safelisted_request_header(StringView { name }, StringView { value });
}

bool web_fetch_is_cors_safelisted_request_header(ReadonlyBytes name, ReadonlyBytes value)
{
    return Infrastructure::is_cors_safelisted_request_header(HTTP::Header { .name = ByteString { name }, .value = ByteString { value } });
}

}
