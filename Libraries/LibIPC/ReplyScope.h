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
#include <LibIPC/Reply.h>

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

// Ends requests together that one thing made, such as a page, while the connection they went out on goes on.
class ReplyScope {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(ReplyScope);
    AK_MAKE_NONMOVABLE(ReplyScope);

public:
    ReplyScope() = default;

    // Lets go of the callbacks without calling them, so a callback may use what owns the scope.
    ~ReplyScope() { release_all(); }

    // Wraps the callback of a request to make it end with this scope.
    template<typename Callback>
    auto track(Callback on_reply)
    {
        using T = typename Detail::ReplyOfCallback<Callback>::Type;
        auto tracked = adopt_ref(*new TrackedCallback<T>(move(on_reply)));
        if (m_is_closed)
            tracked->release();
        else
            m_callbacks.append(*tracked);
        return Function<void(ReplyOr<T>)> { [tracked = move(tracked)](ReplyOr<T> reply) { tracked->call(move(reply)); } };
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
    struct TrackedCallbackBase : public RefCounted<TrackedCallbackBase> {
        virtual ~TrackedCallbackBase()
        {
            if (list_node.is_in_list())
                list_node.remove();
        }
        virtual void cancel() = 0;
        virtual void release() = 0;

        IntrusiveListNode<TrackedCallbackBase> list_node;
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
            if (auto callback = move(on_reply))
                callback(move(reply));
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
