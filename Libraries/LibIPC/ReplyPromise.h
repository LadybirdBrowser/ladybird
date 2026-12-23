/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <LibCore/Promise.h>
#include <LibIPC/Reply.h>

namespace IPC {

inline Error error_from_reply_error(ReplyError error)
{
    switch (error) {
    case ReplyError::PeerDisconnected:
        return Error::from_string_literal("The process that was asked is gone");
    case ReplyError::Abandoned:
        return Error::from_string_literal("The process that was asked gave no answer");
    case ReplyError::Cancelled:
        return Error::from_string_literal("The request was cancelled");
    case ReplyError::TimedOut:
        return Error::from_string_literal("The process that was asked did not answer in time");
    }
    VERIFY_NOT_REACHED();
}

// The callback of a request whose reply settles the promise.
template<typename T>
Function<void(ReplyOr<T>)> settling(NonnullRefPtr<Core::Promise<T>> promise)
{
    return [promise = move(promise)](ReplyOr<T> reply) {
        if (reply.is_error())
            promise->reject(error_from_reply_error(reply.error()));
        else
            promise->resolve(reply.release_value());
    };
}

inline Function<void(ReplyOr<void>)> settling(NonnullRefPtr<Core::Promise<Empty>> promise)
{
    return [promise = move(promise)](ReplyOr<void> reply) {
        if (reply.is_error())
            promise->reject(error_from_reply_error(reply.error()));
        else
            promise->resolve({});
    };
}

// The callback of a request whose reply goes to a callback that takes an error in place of a value.
template<typename T>
Function<void(ReplyOr<T>)> settling(Function<void(ErrorOr<T>)> on_complete)
{
    return [on_complete = move(on_complete)](ReplyOr<T> reply) {
        if (reply.is_error())
            on_complete(error_from_reply_error(reply.error()));
        else
            on_complete(reply.release_value());
    };
}

}
