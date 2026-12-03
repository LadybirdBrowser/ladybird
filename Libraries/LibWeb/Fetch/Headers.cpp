/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/CORS.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Fetch/Headers.h>

namespace Web::Fetch {

namespace {

struct HeadersInitEntryABI {
    ReadonlyBytes name;
    ReadonlyBytes value;
    bool is_pair;
};

}

extern "C" {
// Defined in Bindings/Rust/src/fetch/headers.rs.
Headers* web_rust_fetch_headers_create(JSVM*, HTTP::HeaderList*, u8 guard);
HTTP::HeaderList* web_rust_fetch_headers_header_list(Headers const*);
u8 web_rust_fetch_headers_guard(Headers const*);
void web_rust_fetch_headers_set_guard(Headers*, u8 guard);
JSCompletion web_rust_fetch_headers_append(JSVM*, void* realm, Headers*, ReadonlyBytes name, ReadonlyBytes value);
JSCompletion web_rust_fetch_headers_fill(JSVM*, void* realm, Headers*, HeadersInitEntryABI const* entries, size_t count);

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

// Declared in Bindings/Rust/src/fetch/headers.rs.
bool web_fetch_is_forbidden_request_header(ReadonlyBytes name, ReadonlyBytes value);
bool web_fetch_is_forbidden_response_header_name(ReadonlyBytes name);
bool web_fetch_is_no_cors_safelisted_request_header_name(ReadonlyBytes name);
bool web_fetch_is_privileged_no_cors_request_header_name(ReadonlyBytes name);
bool web_fetch_is_no_cors_safelisted_request_header(ReadonlyBytes name, ReadonlyBytes value);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<Headers> Headers::create(NonnullRefPtr<HTTP::HeaderList> header_list, Guard guard)
{
    return *web_rust_fetch_headers_create(vm_abi(), &header_list.leak_ref(), to_underlying(guard));
}

NonnullRefPtr<HTTP::HeaderList> Headers::header_list() const
{
    return *web_rust_fetch_headers_header_list(this);
}

Headers::Guard Headers::guard() const
{
    return static_cast<Guard>(web_rust_fetch_headers_guard(this));
}

void Headers::set_guard(Guard guard)
{
    web_rust_fetch_headers_set_guard(this, to_underlying(guard));
}

WebIDL::ExceptionOr<void> Headers::append(HTTP::Header const& header)
{
    auto& realm = *JS::VM::the().current_realm();
    TRY(JS::HostABI::completion_from_abi<void>(web_rust_fetch_headers_append(vm_abi(), &realm, this, header.name.bytes(), header.value.bytes())));
    return {};
}

WebIDL::ExceptionOr<void> Headers::fill(HeadersInit const& object)
{
    // NB: The bytes of the headers are the isomorphic encodings of the strings, which Rust fills this with.
    Vector<HTTP::Header> headers;
    Vector<HeadersInitEntryABI> entries;
    object.visit(
        [&](Vector<Vector<String>> const& object) {
            headers.ensure_capacity(object.size());
            entries.ensure_capacity(object.size());
            for (auto const& entry : object) {
                if (entry.size() != 2) {
                    entries.unchecked_append({ {}, {}, false });
                    continue;
                }
                headers.unchecked_append(HTTP::Header::isomorphic_encode(entry[0], entry[1]));
                entries.unchecked_append({ headers.last().name.bytes(), headers.last().value.bytes(), true });
            }
        },
        [&](OrderedHashMap<String, String> const& object) {
            headers.ensure_capacity(object.size());
            entries.ensure_capacity(object.size());
            for (auto const& entry : object) {
                headers.unchecked_append(HTTP::Header::isomorphic_encode(entry.key, entry.value));
                entries.unchecked_append({ headers.last().name.bytes(), headers.last().value.bytes(), true });
            }
        });

    auto& realm = *JS::VM::the().current_realm();
    TRY(JS::HostABI::completion_from_abi<void>(web_rust_fetch_headers_fill(vm_abi(), &realm, this, entries.data(), entries.size())));
    return {};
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

}
