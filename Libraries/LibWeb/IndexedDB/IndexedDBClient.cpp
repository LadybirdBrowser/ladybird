/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/IndexedDB/IndexedDBClient.h>

namespace Web::IndexedDB {

extern "C" {

void web_rust_indexed_db_set_client(IndexedDBClient*);
void web_rust_indexed_db_did_receive_events(u64 client_id, u8 const* bytes, size_t length);
FlatPtr web_rust_indexed_db_answer_devtools(DOM::Document&, InspectionRequest, FlatPtr host, FlatPtr names, FlatPtr options);

bool web_indexed_db_client_connect(IndexedDBClient*, u64 page_id, HTML::EnvironmentSettingsObject*, u64* client_id);
void web_indexed_db_client_request(IndexedDBClient*, u64 client_id, u8 const* bytes, size_t length);
void web_indexed_db_client_disconnect(IndexedDBClient*, u64 client_id);
void web_indexed_db_client_inspect(IndexedDBClient*, u64 client_id, u8 const* bytes, size_t length, void* context, void (*on_result)(void*, u8 const*, size_t));
}

void set_indexed_db_client(IndexedDBClient* client)
{
    web_rust_indexed_db_set_client(client);
}

void indexed_db_did_receive_events(u64 client_id, ReadonlyBytes events)
{
    web_rust_indexed_db_did_receive_events(client_id, events.data(), events.size());
}

Optional<JsonValue> answer_devtools(DOM::Document& document, InspectionRequest request, String const& host, JsonValue const& names, JsonValue const& options)
{
    auto utf16_host = Utf16String::from_utf8(host);
    auto utf16_names = Utf16String::from_utf8(names.serialized());
    auto utf16_options = Utf16String::from_utf8(options.serialized());
    auto answer = web_rust_indexed_db_answer_devtools(document, request, utf16_host.raw_identity(), utf16_names.raw_identity(), utf16_options.raw_identity());
    if (!answer)
        return {};
    return MUST(JsonValue::from_string(Utf16String::adopt_raw(answer).to_utf8()));
}

bool web_indexed_db_client_connect(IndexedDBClient* client, u64 page_id, HTML::EnvironmentSettingsObject* environment, u64* client_id)
{
    auto id = client->connect_to_indexed_db(PageId { page_id }, environment->id());
    if (!id.has_value())
        return false;
    *client_id = *id;
    return true;
}

void web_indexed_db_client_request(IndexedDBClient* client, u64 client_id, u8 const* bytes, size_t length)
{
    client->indexed_db_request(client_id, { bytes, length });
}

void web_indexed_db_client_disconnect(IndexedDBClient* client, u64 client_id)
{
    client->disconnect_from_indexed_db(client_id);
}

void web_indexed_db_client_inspect(IndexedDBClient* client, u64 client_id, u8 const* bytes, size_t length, void* context, void (*on_result)(void*, u8 const*, size_t))
{
    auto result = client->inspect_indexed_db(client_id, { bytes, length });
    on_result(context, result.data(), result.size());
}

}
