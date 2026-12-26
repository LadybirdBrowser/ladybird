/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Span.h>
#include <LibIPC/Forward.h>
#include <LibIPC/RawAttachment.h>
#include <LibIPC/Transport.h>

namespace IPC {

struct FfiThreadSafeMessagePoster {
    void* poster_with_one_reference;
    bool (*try_post)(void* poster, ReadonlyBytes, ReadonlySpan<RawAttachment>);
    void (*set_cancellation_callback)(void* poster, u64 request_id, void* context, void (*run)(void* context), void (*destroy_context)(void* context));
    void (*forget_cancellation_callback)(void* poster, u64 request_id);
    void (*ref)(void* poster);
    void (*unref)(void* poster);
};
static_assert(sizeof(FfiThreadSafeMessagePoster) == 6 * sizeof(void*), "FfiThreadSafeMessagePoster of libipc_rust is written to match this by hand");

class ThreadSafeMessagePoster final : public AtomicRefCounted<ThreadSafeMessagePoster> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<ThreadSafeMessagePoster> create(Transport& transport) { return adopt_ref(*new ThreadSafeMessagePoster(transport)); }

    [[nodiscard]] bool try_post(MessageBuffer&);
    void detach_from_transport();

    // What runs if the peer cancels the request with this number before it is answered.
    void set_cancellation_callback(u64 request_id, Function<void()>);
    Function<void()> take_cancellation_callback(u64 request_id);
    // Runs the callbacks of all the requests that are left, once the connection has ended.
    void run_cancellation_callbacks();

    FfiThreadSafeMessagePoster to_ffi_with_one_reference();

private:
    explicit ThreadSafeMessagePoster(Transport& transport)
        : m_transport(&transport)
    {
    }

    Mutex m_mutex;
    Transport* m_transport { nullptr };
    OrderedHashMap<u64, Function<void()>> m_cancellation_callbacks;
};

}
