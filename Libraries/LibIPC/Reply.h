/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <LibIPC/Message.h>

namespace IPC {

// Why a request got no reply.
enum class ReplyError : u8 {
    // The peer is gone.
    PeerDisconnected,
    // The peer let go of the request without answering it.
    Abandoned,
    // A ReplyScope ended the request on this side.
    Cancelled,
    // The request had a time limit, which passed.
    TimedOut,
};

template<typename T>
using ReplyOr = ErrorOr<T, ReplyError>;

// The answer that a handler owes the sender of a request. A handler may keep it and answer later, from any thread. If
// it is destroyed unanswered, the sender gets ReplyError::Abandoned.
class ReplyBase {
    AK_MAKE_NONCOPYABLE(ReplyBase);

public:
    ReplyBase(ReplyBase&&) = default;
    ReplyBase& operator=(ReplyBase&&);
    ~ReplyBase();

    // Runs the callback if the sender stops waiting before the request is answered, or its connection ends. A handler
    // sets it before it returns to the connection, as a request that is cancelled without one goes on. It runs once, on
    // the thread of the connection, which has to answer the request too. The callback goes once the request is answered.
    void on_cancelled(Function<void()>) const;

protected:
    explicit ReplyBase(Message& request);

    void send(MessageBuffer) const;

private:
    void abandon();

    mutable RefPtr<ThreadSafeMessagePoster> m_poster;
    u32 m_endpoint_magic { 0 };
    u64 m_request_id { 0 };
};

template<typename... Values>
class Reply final : public ReplyBase {
public:
    using EncodeResponse = ErrorOr<MessageBuffer> (*)(Values const&...);

    // The generated receiver of a request makes this, so that the values are encoded where their codecs are known.
    Reply(Message& request, EncodeResponse encode_response)
        : ReplyBase(request)
        , m_encode_response(encode_response)
    {
    }

    // Answers the request, which can be done once.
    void operator()(Values const&... values) const { send(MUST(m_encode_response(values...))); }

private:
    EncodeResponse m_encode_response { nullptr };
};

}
