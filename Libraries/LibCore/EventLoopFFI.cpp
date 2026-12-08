/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Time.h>
#include <LibCore/EventLoopFFI.h>
#include <LibCore/ForeignCallbackContext.h>
#include <LibCore/Timer.h>

static Function<void()> to_function(LadybirdCoreEventLoopTask task)
{
    return [context = Core::ForeignCallbackContext { task.context, task.destroy_context }, run = task.run] {
        run(context.context());
    };
}

Core::WeakEventLoopReference* ladybird_core_event_loop_reference_to_current()
{
    return &Core::EventLoop::current_weak().leak_ref();
}

void ladybird_core_event_loop_reference_release(Core::WeakEventLoopReference* event_loop)
{
    event_loop->unref();
}

bool ladybird_core_event_loop_post(Core::WeakEventLoopReference* event_loop, LadybirdCoreEventLoopTask task)
{
    return event_loop->deferred_invoke(to_function(task));
}

bool ladybird_core_event_loop_post_after(Core::WeakEventLoopReference* event_loop, i64 delay_in_milliseconds, LadybirdCoreEventLoopTask task)
{
    // A timer belongs to the event loop of the thread that starts it.
    return event_loop->deferred_invoke([delay_in_milliseconds, run_task = to_function(task)] mutable {
        auto timer = Core::Timer::create();
        timer->set_single_shot(true);
        timer->set_interval(AK::Duration::from_milliseconds(delay_in_milliseconds));
        timer->on_timeout = [timer, run_task = move(run_task)] mutable {
            run_task();
            // The timer owns this function, so the last reference to it cannot go while the function runs.
            Core::deferred_invoke([timer = move(timer)] { });
        };
        timer->start();
    });
}

Core::EventLoop* ladybird_core_event_loop_create_for_current_thread()
{
    return new Core::EventLoop;
}

void ladybird_core_event_loop_destroy(Core::EventLoop* event_loop)
{
    delete event_loop;
}

size_t ladybird_core_event_loop_pump(Core::EventLoop* event_loop)
{
    return event_loop->pump(Core::EventLoop::WaitMode::PollForEvents);
}
