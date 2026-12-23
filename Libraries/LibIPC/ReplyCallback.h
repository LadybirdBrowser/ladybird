/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/kmalloc.h>
#include <LibIPC/Reply.h>

namespace IPC {

// A request that its sender can cancel. The connection tells it how to, once the request is sent.
class CancellableRequest : public RefCounted<CancellableRequest> {
public:
    virtual ~CancellableRequest() = default;
    virtual void did_send(Function<void()> cancel_request) = 0;
};

struct RequestTerms {
    RefPtr<CancellableRequest> cancellable_request {};
    // After this long without an answer, the request ends with ReplyError::TimedOut, and the peer hears that it is
    // cancelled.
    Optional<AK::Duration> time_limit {};
};

// What the sender of a request gets the reply with: any callback that takes a ReplyOr<T>. A ReplyScope makes one that ends
// with the scope.
template<typename T>
class ReplyCallback {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(ReplyCallback);
    AK_MAKE_DEFAULT_MOVABLE(ReplyCallback);

public:
    template<typename Callback>
    requires(!IsSame<RemoveCVReference<Callback>, ReplyCallback> && IsCallableWithArguments<Callback, void, ReplyOr<T>>)
    ReplyCallback(Callback&& callback, RequestTerms terms = {})
        : m_callback(forward<Callback>(callback))
        , m_terms(move(terms))
    {
    }

    // NB: This is not a call operator, as a Function that is made of this would lose the terms.
    void deliver(ReplyOr<T> reply) const { m_callback(move(reply)); }

    RequestTerms const& terms() const { return m_terms; }
    Function<void(ReplyOr<T>)> release_callback() { return move(m_callback); }

private:
    Function<void(ReplyOr<T>)> m_callback;
    RequestTerms m_terms;
};

}
