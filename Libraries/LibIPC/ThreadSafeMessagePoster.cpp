/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ForeignCallbackContext.h>
#include <LibIPC/Message.h>
#include <LibIPC/ThreadSafeMessagePoster.h>

namespace IPC {

bool ThreadSafeMessagePoster::try_post(MessageBuffer& buffer)
{
    MutexLocker locker(m_mutex);
    if (!m_transport || !m_transport->is_open())
        return false;
    return !buffer.transfer_message(*m_transport).is_error();
}

void ThreadSafeMessagePoster::detach_from_transport()
{
    MutexLocker locker(m_mutex);
    m_transport = nullptr;
}

void ThreadSafeMessagePoster::set_cancellation_callback(u64 request_id, Function<void()> callback)
{
    MutexLocker locker(m_mutex);
    m_cancellation_callbacks.set(request_id, move(callback));
}

Function<void()> ThreadSafeMessagePoster::take_cancellation_callback(u64 request_id)
{
    MutexLocker locker(m_mutex);
    auto callback = m_cancellation_callbacks.take(request_id);
    return callback.has_value() ? callback.release_value() : Function<void()> {};
}

void ThreadSafeMessagePoster::run_cancellation_callbacks()
{
    for (;;) {
        Function<void()> callback;
        {
            MutexLocker locker(m_mutex);
            if (m_cancellation_callbacks.is_empty())
                return;
            callback = m_cancellation_callbacks.take_first();
        }
        callback();
    }
}

static bool try_post_bytes_and_raw_attachments(void* poster, ReadonlyBytes bytes, ReadonlySpan<RawAttachment> attachments)
{
    auto buffer = adopt_encoded_message(bytes, attachments);
    return static_cast<ThreadSafeMessagePoster*>(poster)->try_post(buffer);
}

FfiThreadSafeMessagePoster ThreadSafeMessagePoster::to_ffi_with_one_reference()
{
    ref();
    return {
        .poster_with_one_reference = this,
        .try_post = try_post_bytes_and_raw_attachments,
        .set_cancellation_callback = [](void* poster, u64 request_id, void* context, void (*run)(void*), void (*destroy_context)(void*)) { static_cast<ThreadSafeMessagePoster*>(poster)->set_cancellation_callback(request_id, [context = Core::ForeignCallbackContext { context, destroy_context }, run] { run(context.context()); }); },
        .forget_cancellation_callback = [](void* poster, u64 request_id) { (void)static_cast<ThreadSafeMessagePoster*>(poster)->take_cancellation_callback(request_id); },
        .ref = [](void* poster) { static_cast<ThreadSafeMessagePoster*>(poster)->ref(); },
        .unref = [](void* poster) { static_cast<ThreadSafeMessagePoster*>(poster)->unref(); },
    };
}

}
