/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Encoder.h>
#include <LibIPC/Reply.h>
#include <LibIPC/ThreadSafeMessagePoster.h>

namespace IPC {

ReplyBase::ReplyBase(Message& request)
    : m_poster(request.reply_poster())
    , m_endpoint_magic(request.endpoint_magic())
    , m_request_id(request.request_id())
{
}

ReplyBase& ReplyBase::operator=(ReplyBase&& other)
{
    if (this != &other) {
        abandon();
        m_poster = move(other.m_poster);
        m_endpoint_magic = other.m_endpoint_magic;
        m_request_id = other.m_request_id;
    }
    return *this;
}

ReplyBase::~ReplyBase()
{
    abandon();
}

void ReplyBase::on_cancelled(Function<void()> callback) const
{
    if (m_request_id != 0)
        m_poster->set_cancellation_callback(m_request_id, move(callback));
}

void ReplyBase::send(MessageBuffer response) const
{
    // A peer may send the request without a number, and then waits for nothing.
    if (m_request_id == 0)
        return;
    auto poster = move(m_poster);
    VERIFY(poster);
    // NB: What the callback captured goes last, as it can hold what holds this reply.
    auto cancellation_callback = poster->take_cancellation_callback(m_request_id);
    response.abandon_request_if_too_big_to_send();
    response.set_request_id(m_request_id);
    (void)poster->try_post(response);
}

void ReplyBase::abandon()
{
    if (!m_poster)
        return;
    MessageBuffer response;
    Encoder encoder { response };
    MUST(encoder.encode(MessageHeader { m_endpoint_magic, ABANDONED_REQUEST_MESSAGE_ID }));
    send(move(response));
}

}
