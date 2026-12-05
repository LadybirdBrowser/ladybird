/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/IndexedDB/IDBFactory.h>

// The C ABI of the Rust implementation of IndexedDB, Libraries/LibWeb/Bindings/Rust/src/indexed_db/exports.rs.
extern "C" {
void* web_rust_indexed_db_create_factory(void* realm);
bool web_rust_indexed_db_cleanup_indexed_database_transactions(void* event_loop);
void web_rust_indexed_db_close_all_connections(void* realm);
}

namespace Web::IndexedDB {

GC::Ref<IDBFactory> IDBFactory::create(JS::Realm& realm)
{
    return *static_cast<IDBFactory*>(web_rust_indexed_db_create_factory(&realm));
}

bool cleanup_indexed_database_transactions(HTML::EventLoop& event_loop)
{
    return web_rust_indexed_db_cleanup_indexed_database_transactions(&event_loop);
}

void close_all_database_connections(JS::Realm& realm)
{
    web_rust_indexed_db_close_all_connections(&realm);
}

}
