/*
 * Copyright (c) 2021, sin-ack <sin-ack@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/RefCounted.h>
#include <LibCore/EventLoop.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>

namespace {

// Notes when its last reference goes away.
class Sentinel : public RefCounted<Sentinel> {
public:
    explicit Sentinel(bool& freed)
        : m_freed(freed)
    {
    }

    ~Sentinel() { m_freed = true; }

private:
    bool& m_freed;
};

// Posts events holding a sentinel to its event loop as it is freed, enough to make the queue's storage grow.
class PostsWhenFreed : public RefCounted<PostsWhenFreed> {
public:
    PostsWhenFreed(Core::EventLoop& event_loop, NonnullRefPtr<Sentinel> sentinel)
        : m_event_loop(event_loop)
        , m_sentinel(move(sentinel))
    {
    }

    ~PostsWhenFreed()
    {
        for (size_t i = 0; i < 256; ++i)
            m_event_loop.deferred_invoke([sentinel = m_sentinel] { });
    }

private:
    Core::EventLoop& m_event_loop;
    NonnullRefPtr<Sentinel> m_sentinel;
};

}

TEST_CASE(deferred_invoke)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Core::EventLoop event_loop;
    auto reaper = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(250), [] {
        warnln("I waited for the deferred_invoke to happen, but it never did!");
        VERIFY_NOT_REACHED();
    });

    Core::deferred_invoke([&event_loop] {
        event_loop.quit(0);
    });

    event_loop.exec();
}

TEST_CASE(events_posted_as_their_queue_frees_another_are_freed_with_the_queue)
{
    Core::EventLoop event_loop;
    bool posted_events_freed = false;
    event_loop.deferred_invoke([poster = make_ref_counted<PostsWhenFreed>(event_loop, make_ref_counted<Sentinel>(posted_events_freed))] { });

    Core::ThreadEventQueue::destroy_current();

    EXPECT(posted_events_freed);
}

TEST_CASE(discarded_events_are_freed_without_running_and_the_queue_stays)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Core::EventLoop event_loop;
    auto& queue = Core::ThreadEventQueue::current();

    IGNORE_USE_IN_ESCAPING_LAMBDA bool discarded_event_ran = false;
    bool posted_events_freed = false;
    event_loop.deferred_invoke([&, poster = make_ref_counted<PostsWhenFreed>(event_loop, make_ref_counted<Sentinel>(posted_events_freed))] { discarded_event_ran = true; });

    queue.discard_pending_events();
    EXPECT(posted_events_freed);
    EXPECT(!queue.has_pending_events());
    EXPECT_EQ(&Core::ThreadEventQueue::current(), &queue);

    IGNORE_USE_IN_ESCAPING_LAMBDA bool later_event_ran = false;
    event_loop.deferred_invoke([&] { later_event_ran = true; });
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(later_event_ran);
    EXPECT(!discarded_event_ran);
}
