/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StdLibExtras.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::FFI {

struct IndexedDbBackend;
struct IndexedDbRequest;

}

namespace Web::IndexedDB {

// Persistence receives opaque metadata and record rows; writes between begin_write() and end_write() are atomic.
class WEBCOMMON_API BackendPersistence {
public:
    virtual ~BackendPersistence() = default;

    using OnDatabase = Function<void(ReadonlyBytes name, ReadonlyBytes metadata)>;
    // A record has no value here if it is larger than what load() was asked for, only its length.
    using OnRecord = Function<void(ReadonlyBytes database, u64 store, ReadonlyBytes key, Optional<ReadonlyBytes> value, size_t value_length, ReadonlyBytes index_keys)>;
    // Returns whether every row could be read; none is handed over if not.
    virtual bool load(StringView storage_key, size_t largest_value, OnDatabase const&, OnRecord const&) = 0;

    // The value of a record's row, if there is one that could be read.
    virtual Optional<ByteBuffer> read_value(StringView storage_key, ReadonlyBytes database, u64 store, ReadonlyBytes key) = 0;

    virtual void begin_write(StringView storage_key, ReadonlyBytes database) = 0;
    virtual void put_metadata(ReadonlyBytes metadata) = 0;
    virtual void put_record(u64 store, ReadonlyBytes key, ReadonlyBytes value, ReadonlyBytes index_keys) = 0;
    virtual void delete_record(u64 store, ReadonlyBytes key) = 0;
    virtual void delete_store(u64 store) = 0;
    virtual void delete_database() = 0;
    // Returns whether the changes were made.
    // A durable write returns only once its changes have reached the disk.
    virtual bool end_write(bool durable) = 0;

    // Delete all databases and records of the storage key in a single transaction.
    virtual bool delete_storage_key(StringView storage_key) = 0;
};

class WEBCOMMON_API BackendRequest {
    AK_MAKE_NONCOPYABLE(BackendRequest);

public:
    BackendRequest(ReadonlyBytes bytes)
        : m_bytes(bytes)
    {
    }

    explicit BackendRequest(FFI::IndexedDbRequest* decoded)
        : m_decoded(decoded)
    {
    }

    BackendRequest(BackendRequest&& other)
        : m_bytes(other.m_bytes)
        , m_decoded(exchange(other.m_decoded, nullptr))
    {
    }

    ~BackendRequest();

    ReadonlyBytes bytes() const { return m_bytes; }
    FFI::IndexedDbRequest* take_decoded() { return exchange(m_decoded, nullptr); }

private:
    ReadonlyBytes m_bytes;
    FFI::IndexedDbRequest* m_decoded { nullptr };
};

class WEBCOMMON_API Backend {
    AK_MAKE_NONCOPYABLE(Backend);
    AK_MAKE_NONMOVABLE(Backend);

public:
    AK_ALLOC_WITH_KMALLOC;

    Backend();

    // A backend that keeps its databases between runs in the persistence, which must outlive it.
    explicit Backend(BackendPersistence&);

    ~Backend();

    void connect_client(u64 client_id, StringView storage_key);
    void disconnect_client(u64 client_id);

    // Returns false for bytes that don't decode as a request.
    bool handle_request(u64 client_id, BackendRequest& request);

    // Answers what the developer tools ask of a client's databases, encoded; none for bytes that don't decode as a
    // question.
    Optional<ByteBuffer> inspect(u64 client_id, ReadonlyBytes inspection);

    // Hands over each client's events since the last call, as one encoded list per client.
    void take_events(Function<void(u64 client_id, ReadonlyBytes events)> const&);

    Vector<String> storage_keys_written_since(UnixDateTime) const;

    u64 usage(StringView storage_key);

    // Aborts transactions and closes connections. Returns false, keeping affected databases, if row deletion fails.
    bool clear_storage_key(StringView storage_key);

private:
    FFI::IndexedDbBackend* m_backend { nullptr };
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::IndexedDB::BackendRequest const&);

template<>
WEBCOMMON_API ErrorOr<Web::IndexedDB::BackendRequest> decode(Decoder&);

}
