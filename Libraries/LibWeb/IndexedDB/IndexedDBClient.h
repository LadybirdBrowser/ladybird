/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/IndexedDB/InspectionRequest.h>
#include <LibWebCommon/Page/PageId.h>

namespace Web::IndexedDB {

// Per-thread link to Hub, directly for WebContent or through the worker's connection for worker threads.
class WEB_API IndexedDBClient {
public:
    virtual ~IndexedDBClient() = default;

    // A client of the backend for an environment, bound to the environment's storage key. A worker's link has no
    // page, and ignores the page id.
    virtual Optional<u64> connect_to_indexed_db(PageId, HTML::EnvironmentId const&) = 0;
    virtual void indexed_db_request(u64 client_id, ReadonlyBytes request) = 0;
    virtual void disconnect_from_indexed_db(u64 client_id) = 0;

    // Asks what the developer tools show of a client's databases, and waits for the encoded answer, which is empty if
    // there's none. Only a document's link is ever asked.
    virtual ByteBuffer inspect_indexed_db(u64 client_id, ReadonlyBytes inspection) = 0;
};

WEB_API void set_indexed_db_client(IndexedDBClient*);

WEB_API void indexed_db_did_receive_events(u64 client_id, ReadonlyBytes events);

// The answer to a request of DevTools about the host's databases of the document, or none if the request failed.
WEB_API Optional<JsonValue> answer_devtools(DOM::Document&, InspectionRequest, String const& host, JsonValue const& names, JsonValue const& options);

}
