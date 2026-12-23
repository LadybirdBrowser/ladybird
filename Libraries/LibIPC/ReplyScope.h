/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/IntrusiveList.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/Vector.h>
#include <LibIPC/ReplyCallback.h>

namespace IPC {

namespace Detail {

template<typename Callback>
struct ReplyOfCallback : ReplyOfCallback<decltype(&Callback::operator())> { };

template<typename Callback, typename ReplyOrError>
struct ReplyOfCallback<void (Callback::*)(ReplyOrError) const> {
    using Type = typename RemoveCVReference<ReplyOrError>::ResultType;
};

template<typename Callback, typename ReplyOrError>
struct ReplyOfCallback<void (Callback::*)(ReplyOrError)> {
    using Type = typename RemoveCVReference<ReplyOrError>::ResultType;
};

}

// Ends requests together that one thing made, such as a page, while the connection they went out on goes on. The peer
// hears of each that is still unanswered; see Reply::on_cancelled().
class ReplyScope {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(ReplyScope);
    AK_MAKE_NONMOVABLE(ReplyScope);

public:
    ReplyScope() = default;

    // Lets go of the callbacks without calling them, so a callback may use what owns the scope.
    ~ReplyScope() { release_all(); }

    // Wraps the callback of a request to make it end with this scope, or after the time limit.
    template<typename Callback>
    auto track(Callback on_reply, Optional<AK::Duration> time_limit = {})
    {
        using T = typename Detail::ReplyOfCallback<Callback>::Type;
        auto tracked = adopt_ref(*new TrackedCallback<T>(move(on_reply)));
        if (m_is_closed)
            tracked->release();
        else
            m_callbacks.append(*tracked);
        return ReplyCallback<T> { [tracked](ReplyOr<T> reply) { tracked->call(move(reply)); }, { tracked, time_limit } };
    }

    bool is_empty() const { return m_callbacks.is_empty(); }

    // Calls every callback that has not got its reply with ReplyError::Cancelled, before this returns.
    void cancel_all()
    {
        for (auto& callback : take_all())
            callback->cancel();
    }

    // Lets go of the callbacks without calling them, and also of the callback of any later request.
    void close()
    {
        m_is_closed = true;
        release_all();
    }

private:
    struct TrackedCallbackBase : public CancellableRequest {
        virtual ~TrackedCallbackBase() override
        {
            if (list_node.is_in_list())
                list_node.remove();
        }
        virtual void cancel() = 0;
        virtual void release() = 0;

        void cancel_request()
        {
            if (auto cancel = move(cancel_sent_request))
                cancel();
        }

        IntrusiveListNode<TrackedCallbackBase> list_node;
        Function<void()> cancel_sent_request;
    };

    template<typename T>
    struct TrackedCallback final : public TrackedCallbackBase {
        explicit TrackedCallback(Function<void(ReplyOr<T>)> on_reply)
            : on_reply(move(on_reply))
        {
        }

        void call(ReplyOr<T> reply)
        {
            if (this->list_node.is_in_list())
                this->list_node.remove();
            this->cancel_sent_request = nullptr;
            if (auto callback = move(on_reply))
                callback(move(reply));
        }

        virtual void did_send(Function<void()> cancel) override
        {
            this->cancel_sent_request = move(cancel);
            if (!on_reply)
                this->cancel_request();
        }

        virtual void cancel() override { call(ReplyError::Cancelled); }
        virtual void release() override { on_reply = nullptr; }

        Function<void(ReplyOr<T>)> on_reply;
    };

    Vector<NonnullRefPtr<TrackedCallbackBase>> take_all()
    {
        Vector<NonnullRefPtr<TrackedCallbackBase>> callbacks;
        while (auto* callback = m_callbacks.take_first())
            callbacks.append(*callback);
        // The peer hears of the newest request first, as it can start on that one once an older one ends.
        for (auto& callback : callbacks.in_reverse())
            callback->cancel_request();
        return callbacks;
    }

    void release_all()
    {
        for (auto& callback : take_all())
            callback->release();
    }

    IntrusiveList<&TrackedCallbackBase::list_node> m_callbacks;
    bool m_is_closed { false };
};

}
