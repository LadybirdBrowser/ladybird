/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibHTTP/HeaderList.h>
#include <LibWeb/Fetch/Headers.h>

namespace Web::Fetch {

extern "C" {
// Declared in Bindings/Rust/src/fetch/infrastructure/http/header_list.rs.
HTTP::HeaderList* web_fetch_header_list_create();
void web_fetch_header_list_unref(HTTP::HeaderList*);
bool web_fetch_header_list_get(HTTP::HeaderList const*, ReadonlyBytes name, void* bytes, void (*on_bytes)(void*, ReadonlyBytes));
void web_fetch_header_list_append(HTTP::HeaderList*, ReadonlyBytes name, ReadonlyBytes value);
bool web_fetch_header_list_for_each(HTTP::HeaderList const*, void* context, bool (*on_header)(void*, ReadonlyBytes name, ReadonlyBytes value));
}

HTTP::HeaderList* web_fetch_header_list_create()
{
    return &HTTP::HeaderList::create().leak_ref();
}

void web_fetch_header_list_unref(HTTP::HeaderList* header_list)
{
    header_list->unref();
}

bool web_fetch_header_list_get(HTTP::HeaderList const* header_list, ReadonlyBytes name, void* bytes, void (*on_bytes)(void*, ReadonlyBytes))
{
    auto value = header_list->get(StringView { name });
    if (!value.has_value())
        return false;
    on_bytes(bytes, value->bytes());
    return true;
}

void web_fetch_header_list_append(HTTP::HeaderList* header_list, ReadonlyBytes name, ReadonlyBytes value)
{
    header_list->append({ ByteString { name }, ByteString { value } });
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

}
