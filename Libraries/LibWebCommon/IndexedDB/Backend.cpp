/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/System.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibWebCommon/IndexedDB/Backend.h>
#include <LibWebCommon/RustFFI.h>

namespace Web::IndexedDB {

static void limit_to_memory(FFI::IndexedDbBackend* backend)
{
    // NB: A memory size too small to be right means it couldn't be read, and a fixed limit stands in.
    static constexpr u64 smallest_plausible_memory = 256 * MiB;
    static constexpr u64 fallback_limit = 1 * GiB;
    auto memory = Core::System::physical_memory_bytes();
    FFI::rust_indexed_db_backend_set_session_limit(backend, memory >= smallest_plausible_memory ? memory / 4 : fallback_limit);
}

Backend::Backend()
    : m_backend(FFI::rust_indexed_db_backend_create())
{
    limit_to_memory(m_backend);
}

static bool load_rows(void* context, u8 const* storage_key, size_t storage_key_length, size_t largest_value, void* sink,
    void (*on_database)(void*, u8 const*, size_t, u8 const*, size_t),
    void (*on_record)(void*, u8 const*, size_t, u64, u8 const*, size_t, bool, u8 const*, size_t, u8 const*, size_t))
{
    return static_cast<BackendPersistence*>(context)->load(
        StringView { storage_key, storage_key_length }, largest_value,
        [&](ReadonlyBytes name, ReadonlyBytes metadata) {
            on_database(sink, name.data(), name.size(), metadata.data(), metadata.size());
        },
        [&](ReadonlyBytes database, u64 store, ReadonlyBytes key, Optional<ReadonlyBytes> value, size_t value_length, ReadonlyBytes index_keys) {
            on_record(sink, database.data(), database.size(), store, key.data(), key.size(), value.has_value(), value.value_or({}).data(), value_length, index_keys.data(), index_keys.size());
        });
}

static bool read_row_value(void* context, u8 const* storage_key, size_t storage_key_length, u8 const* database, size_t database_length, u64 store, u8 const* key, size_t key_length, void* sink, void (*on_value)(void*, u8 const*, size_t))
{
    auto value = static_cast<BackendPersistence*>(context)->read_value(StringView { storage_key, storage_key_length }, { database, database_length }, store, { key, key_length });
    if (!value.has_value())
        return false;
    on_value(sink, value->data(), value->size());
    return true;
}

static FFI::IndexedDbPersistenceCallbacks callbacks_for(BackendPersistence& persistence)
{
    return {
        .context = &persistence,
        .load = load_rows,
        .read_value = read_row_value,
        .begin_write = [](void* context, u8 const* storage_key, size_t storage_key_length, u8 const* database, size_t database_length) { static_cast<BackendPersistence*>(context)->begin_write(StringView { storage_key, storage_key_length }, { database, database_length }); },
        .put_metadata = [](void* context, u8 const* metadata, size_t length) { static_cast<BackendPersistence*>(context)->put_metadata({ metadata, length }); },
        .put_record = [](void* context, u64 store, u8 const* key, size_t key_length, u8 const* value, size_t value_length, u8 const* index_keys, size_t index_keys_length) { static_cast<BackendPersistence*>(context)->put_record(store, { key, key_length }, { value, value_length }, { index_keys, index_keys_length }); },
        .delete_record = [](void* context, u64 store, u8 const* key, size_t key_length) { static_cast<BackendPersistence*>(context)->delete_record(store, { key, key_length }); },
        .delete_store = [](void* context, u64 store) { static_cast<BackendPersistence*>(context)->delete_store(store); },
        .delete_database = [](void* context) { static_cast<BackendPersistence*>(context)->delete_database(); },
        .end_write = [](void* context, bool durable) { return static_cast<BackendPersistence*>(context)->end_write(durable); },
        .delete_storage_key = [](void* context, u8 const* storage_key, size_t length) { return static_cast<BackendPersistence*>(context)->delete_storage_key(StringView { storage_key, length }); },
    };
}

Backend::Backend(BackendPersistence& persistence)
    : m_backend(FFI::rust_indexed_db_backend_create_persistent(callbacks_for(persistence)))
{
    limit_to_memory(m_backend);
}

Backend::~Backend()
{
    FFI::rust_indexed_db_backend_destroy(m_backend);
}

void Backend::connect_client(u64 client_id, StringView storage_key)
{
    FFI::rust_indexed_db_backend_connect_client(m_backend, client_id, reinterpret_cast<u8 const*>(storage_key.characters_without_null_termination()), storage_key.length());
}

void Backend::disconnect_client(u64 client_id)
{
    FFI::rust_indexed_db_backend_disconnect_client(m_backend, client_id);
}

BackendRequest::~BackendRequest()
{
    if (m_decoded)
        FFI::rust_indexed_db_destroy_request(m_decoded);
}

bool Backend::handle_request(u64 client_id, BackendRequest& request)
{
    return FFI::rust_indexed_db_backend_handle(m_backend, client_id, request.take_decoded());
}

Optional<ByteBuffer> Backend::inspect(u64 client_id, ReadonlyBytes inspection)
{
    Optional<ByteBuffer> result;
    auto decoded = FFI::rust_indexed_db_backend_inspect(m_backend, client_id, inspection.data(), inspection.size(), &result, [](void* context, u8 const* bytes, size_t length) {
        auto& result = *static_cast<Optional<ByteBuffer>*>(context);
        result = MUST(ByteBuffer::copy(bytes, length));
    });
    if (!decoded)
        return {};
    return result;
}

void Backend::take_events(Function<void(u64 client_id, ReadonlyBytes events)> const& callback)
{
    FFI::rust_indexed_db_backend_take_events(m_backend, const_cast<void*>(static_cast<void const*>(&callback)), [](void* context, u64 client_id, u8 const* bytes, size_t length) {
        auto const& callback = *static_cast<Function<void(u64, ReadonlyBytes)> const*>(context);
        callback(client_id, { bytes, length });
    });
}

Vector<String> Backend::storage_keys_written_since(UnixDateTime since) const
{
    Vector<String> storage_keys;
    auto since_milliseconds = static_cast<u64>(max<i64>(since.milliseconds_since_epoch(), 0));
    FFI::rust_indexed_db_backend_storage_keys_written_since(m_backend, since_milliseconds, &storage_keys, [](void* context, u8 const* bytes, size_t length) {
        static_cast<Vector<String>*>(context)->append(MUST(String::from_utf8(StringView { bytes, length })));
    });
    return storage_keys;
}

u64 Backend::usage(StringView storage_key)
{
    return FFI::rust_indexed_db_backend_usage(m_backend, reinterpret_cast<u8 const*>(storage_key.characters_without_null_termination()), storage_key.length());
}

bool Backend::clear_storage_key(StringView storage_key)
{
    return FFI::rust_indexed_db_backend_clear_storage_key(m_backend, reinterpret_cast<u8 const*>(storage_key.characters_without_null_termination()), storage_key.length());
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Web::IndexedDB::BackendRequest const& request)
{
    return encoder.encode(request.bytes());
}

template<>
ErrorOr<Web::IndexedDB::BackendRequest> decode(Decoder& decoder)
{
    auto size = TRY(decoder.decode_size());
    auto bytes = TRY(decoder.stream().read_in_place<u8 const>(size));
    return Web::IndexedDB::BackendRequest { Web::FFI::rust_indexed_db_decode_request(bytes.data(), bytes.size()) };
}

}
