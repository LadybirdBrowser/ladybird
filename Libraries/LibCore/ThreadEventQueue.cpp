/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/Once.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibCore/EventLoopImplementation.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/Promise.h>
#include <LibCore/ThreadEventQueue.h>
#include <errno.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <pthread.h>
#endif

namespace Core {

struct ThreadEventQueue::Private {
    AK_ALLOC_WITH_KMALLOC;

    struct QueuedEvent {
        AK_MAKE_NONCOPYABLE(QueuedEvent);
        AK_MAKE_DEFAULT_MOVABLE(QueuedEvent);

    public:
        QueuedEvent(RefPtr<EventReceiver> const& receiver, Event::Type event_type, u64 timer_generation = 0)
            : receiver(receiver)
            , timer_generation(timer_generation)
            , event_type(event_type)
        {
        }

        QueuedEvent(Function<void()>&& invokee)
            : m_invokee(move(invokee))
            , event_type(Event::Type::DeferredInvoke)
        {
        }

        ~QueuedEvent() = default;

        WeakPtr<EventReceiver> receiver;
        u64 timer_generation { 0 };
        Function<void()> m_invokee;
        u8 event_type { Event::Type::Invalid };
    };

    Mutex mutex;
    Vector<QueuedEvent> queued_events;
    // Only the queue's own thread reads and writes this.
    size_t processing_depth { 0 };
    size_t undispatched_events { 0 };
};

#if defined(AK_OS_WINDOWS)
static constinit thread_local ThreadEventQueue* s_current_thread_event_queue = nullptr;

struct CurrentThreadEventQueueOwner {
    ~CurrentThreadEventQueueOwner()
    {
        if (RtlDllShutdownInProgress())
            return;
        ThreadEventQueue::destroy_current();
    }
};

static thread_local CurrentThreadEventQueueOwner s_current_thread_event_queue_owner;
#else
static pthread_key_t s_current_thread_event_queue_key;

static auto& current_thread_event_queue_key_once()
{
    static NeverDestroyed<OnceFlag> once;
    return *once;
}
#endif

static void set_current_thread_event_queue(ThreadEventQueue* queue)
{
#if defined(AK_OS_WINDOWS)
    if (queue)
        (void)s_current_thread_event_queue_owner;
    s_current_thread_event_queue = queue;
#else
    pthread_setspecific(s_current_thread_event_queue_key, queue);
#endif
}

ThreadEventQueue* ThreadEventQueue::current_or_null()
{
#if defined(AK_OS_WINDOWS)
    return s_current_thread_event_queue;
#else
    call_once(current_thread_event_queue_key_once(), [] {
        pthread_key_create(&s_current_thread_event_queue_key, [](void* value) {
            if (value)
                delete static_cast<ThreadEventQueue*>(value);
        });
    });

    return static_cast<ThreadEventQueue*>(pthread_getspecific(s_current_thread_event_queue_key));
#endif
}

ThreadEventQueue& ThreadEventQueue::current()
{
    auto* ptr = current_or_null();
    if (!ptr) {
        ptr = new ThreadEventQueue;
        set_current_thread_event_queue(ptr);
    }
    return *ptr;
}

void ThreadEventQueue::destroy_current()
{
    // An event's receiver may post another event as it is freed, which makes the thread a new queue.
    while (auto* queue = current_or_null()) {
        set_current_thread_event_queue(nullptr);
        delete queue;
    }
}

ThreadEventQueue::ThreadEventQueue()
    : m_private(make<Private>())
{
}

ThreadEventQueue::~ThreadEventQueue()
{
    discard_pending_events();
}

void ThreadEventQueue::discard_pending_events()
{
    // An event may post another to this queue as it is freed, so the queue empties until nothing is left.
    while (true) {
        Vector<Private::QueuedEvent> events;
        {
            MutexLocker lock(m_private->mutex);
            if (m_private->queued_events.is_empty())
                break;
            events = move(m_private->queued_events);
        }
    }
}

void ThreadEventQueue::post_event(Core::EventReceiver* receiver, Core::Event::Type event_type)
{
    {
        MutexLocker lock(m_private->mutex);
        m_private->queued_events.empend(receiver, event_type);
    }
    Core::EventLoopManager::the().did_post_event();
}

void ThreadEventQueue::post_timer_event(Core::EventReceiver* receiver, u64 timer_generation)
{
    {
        MutexLocker lock(m_private->mutex);
        m_private->queued_events.empend(receiver, Event::Type::Timer, timer_generation);
    }
    Core::EventLoopManager::the().did_post_event();
}

void ThreadEventQueue::deferred_invoke(Function<void()>&& invokee)
{
    {
        MutexLocker lock(m_private->mutex);
        m_private->queued_events.empend(move(invokee));
    }
    Core::EventLoopManager::the().did_post_event();
}

size_t ThreadEventQueue::process()
{
    decltype(m_private->queued_events) events;
    {
        MutexLocker locker(m_private->mutex);
        events = move(m_private->queued_events);
    }

    ++m_private->processing_depth;
    auto undispatched_events_of_outer_batch = m_private->undispatched_events;
    ScopeGuard leave = [&] {
        --m_private->processing_depth;
        m_private->undispatched_events = undispatched_events_of_outer_batch;
    };

    auto undispatched_events = events.size();
    for (auto& queued_event : events) {
        m_private->undispatched_events = undispatched_events_of_outer_batch + --undispatched_events;
        if (auto receiver = queued_event.receiver.strong_ref()) {
            switch (queued_event.event_type) {
            case Event::Type::Timer: {
                TimerEvent timer_event { queued_event.timer_generation };
                receiver->dispatch_event(timer_event);
                break;
            }
            case Event::Type::NotifierActivation: {
                NotifierActivationEvent notifier_activation_event;
                receiver->dispatch_event(notifier_activation_event);
                break;
            }
            default:
                VERIFY_NOT_REACHED();
            }
        } else {
            if (queued_event.event_type == Event::Type::DeferredInvoke) {
                queued_event.m_invokee();
            } else {
                // Receiver gone, drop the event.
            }
        }
    }

    return events.size();
}

bool ThreadEventQueue::is_processing_nested() const
{
    return m_private->processing_depth > 1;
}

bool ThreadEventQueue::has_undispatched_events() const
{
    return m_private->undispatched_events > 0;
}

bool ThreadEventQueue::has_pending_events() const
{
    MutexLocker locker(m_private->mutex);
    return !m_private->queued_events.is_empty();
}

}
