/*
 * Copyright (c) 2021-2025, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/ScopeGuard.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibGC/RootVector.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/TaskQueue.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(TaskQueue);

TaskQueue::TaskQueue(HTML::EventLoop& event_loop)
    : m_event_loop(event_loop)
{
}

TaskQueue::~TaskQueue() = default;

void TaskQueue::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_event_loop);
    for (auto& task : m_tasks)
        visitor.visit(task);
    for (auto& task : m_idle_tasks)
        visitor.visit(task);
    visitor.visit(m_last_added_task);
    visitor.visit(m_discarded_tasks);
}

void TaskQueue::add(GC::Ref<Task> task)
{
    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-closing
    // Once the WorkerGlobalScope's closing flag is set to true, the event loop's task queues must discard any further
    // tasks that would be added to them (tasks already on the queue are unaffected except where otherwise specified).
    if (m_discards_further_tasks) {
        task->discard();
        return;
    }

    // A task that follows an element stays queued until the event loop's scan reaches it, so it still runs if the element
    // is adopted out of a destroyed document before then.
    auto const* document = task->follows_an_element() ? nullptr : task->document();

    // AD-HOC: Don't enqueue tasks for temporary (inert) documents used for fragment parsing.
    // FIXME: There's ongoing spec work to remove such documents: https://github.com/whatwg/html/pull/11970
    if (document && document->is_temporary_document_for_fragment_parsing()) {
        task->discard();
        return;
    }

    // AD-HOC: Don't enqueue a task for a destroyed document either: "destroy a document" removes the document's
    //         tasks from every task queue, and a destroyed document is never fully active again, so a task queued
    //         for it afterwards could never run. It would only sit in the queue — and queuing it wakes the event
    //         loop, which then scans the whole queue for a runnable task, but finds none.
    if (document && document->has_been_destroyed()) {
        task->discard();
        return;
    }

    m_last_added_task = task.ptr();
    if (task->priority() == Task::Priority::Idle)
        m_idle_tasks.append(*task);
    else
        m_tasks.append(*task);
    m_event_loop->schedule_for_queued_task();
}

// A task that is runnable, whose page does not stand still, and that no rendering update in flight holds back.
// https://wicg.github.io/page-lifecycle/#html-html-event-loop-definitions
bool TaskQueue::is_runnable_now(Task const& task) const
{
    auto const* document = task.document();
    return Task::is_runnable_with_document(document)
        && !(document && document->page().stands_still())
        && !m_event_loop->holds_tasks_of(document);
}

// Whether a rendering task lets the tasks behind it go first until the rendering update in flight has gone on.
static bool rendering_task_yields(EventLoop const& event_loop)
{
    return event_loop.rendering_task_yields_to_first_style_update() || event_loop.rendering_task_yields_to_intersection_observations();
}

GC::Ptr<Task> TaskQueue::take_first_runnable()
{
    if (m_event_loop->execution_paused())
        return nullptr;

    ScopeGuard run_discard_steps_guard { [&] { run_discard_steps(); } };

    GC::Ptr<Task> rendering_task_that_yielded;
    for (auto it = m_tasks.begin(); it != m_tasks.end();) {
        auto& task = *it;

        if (m_event_loop->running_rendering_task() && task.source() == Task::Source::Rendering) {
            ++it;
            continue;
        }

        if (task.source() == Task::Source::Rendering && rendering_task_yields(*m_event_loop)) {
            ++it;
            continue;
        }

        // While the last rendering update has not finished, the next rendering task keeps its place in the queue, and
        // the tasks after it wait behind it until the update has finished.
        if (task.source() == Task::Source::Rendering && m_event_loop->holds_rendering_opportunity())
            return nullptr;

        if (task.source() == Task::Source::Rendering && is_runnable_now(task) && m_event_loop->rendering_task_yields_to_document_loading()) {
            rendering_task_that_yielded = &task;
            ++it;
            continue;
        }

        if (is_runnable_now(task)) {
            if (m_last_added_task.ptr() == &task)
                m_last_added_task = {};
            it.erase();
            return &task;
        }

        if (task.is_permanently_unrunnable()) {
            ++it;
            remove_without_running(m_tasks, task);
            continue;
        }

        ++it;
    }

    // NB: What has been posted to the platform event loop may be what queues the task that the rendering task yields to.
    if (rendering_task_that_yielded) {
        if (Core::ThreadEventQueue::current().has_pending_events())
            return nullptr;
        if (m_last_added_task.ptr() == rendering_task_that_yielded.ptr())
            m_last_added_task = {};
        m_tasks.remove(*rendering_task_that_yielded);
        return rendering_task_that_yielded;
    }

    for (auto it = m_idle_tasks.begin(); it != m_idle_tasks.end();) {
        auto& task = *it;

        if (is_runnable_now(task)) {
            if (m_last_added_task.ptr() == &task)
                m_last_added_task = {};
            it.erase();
            return &task;
        }

        if (task.is_permanently_unrunnable()) {
            ++it;
            remove_without_running(m_idle_tasks, task);
            continue;
        }

        ++it;
    }
    return nullptr;
}

bool TaskQueue::has_runnable_tasks() const
{
    if (m_event_loop->execution_paused())
        return false;

    for (auto& task : m_tasks) {
        if (m_event_loop->running_rendering_task() && task.source() == Task::Source::Rendering)
            continue;
        if (task.source() == Task::Source::Rendering && rendering_task_yields(*m_event_loop))
            continue;
        if (task.source() == Task::Source::Rendering && m_event_loop->holds_rendering_opportunity())
            return false;
        if (is_runnable_now(task))
            return true;
    }

    for (auto& task : m_idle_tasks) {
        if (is_runnable_now(task))
            return true;
    }
    return false;
}

void TaskQueue::for_each_task(Function<void(Task const&)> callback) const
{
    for (auto const& task : m_tasks)
        callback(task);
    for (auto const& task : m_idle_tasks)
        callback(task);
}

bool TaskQueue::has_tasks_that_may_belong_to(Page const& page) const
{
    auto may_belong_to_page = [&](Task const& task) {
        // NB: A task without a document does not say whose it is, but a rendering update passes over frozen pages.
        if (auto const* document = task.document())
            return &document->page() == &page;
        return task.source() != Task::Source::Rendering;
    };
    return any_of(m_tasks, may_belong_to_page) || any_of(m_idle_tasks, may_belong_to_page);
}

void TaskQueue::remove_tasks_matching(Function<bool(HTML::Task const&)> filter)
{
    auto remove_matching_tasks = [&](auto& tasks) {
        for (auto it = tasks.begin(); it != tasks.end();) {
            auto& task = *it;
            ++it;
            if (filter(task))
                remove_without_running(tasks, task);
        }
    };
    remove_matching_tasks(m_tasks);
    remove_matching_tasks(m_idle_tasks);
    run_discard_steps();
}

void TaskQueue::remove_without_running(Task::Queue& tasks, Task& task)
{
    if (m_last_added_task.ptr() == &task)
        m_last_added_task = {};
    tasks.remove(task);
    m_discarded_tasks.append(task);
}

// NB: Discard steps run once the queue is no longer being walked, as they may queue or remove tasks.
void TaskQueue::run_discard_steps()
{
    while (!m_discarded_tasks.is_empty()) {
        GC::RootVector discarded_tasks { move(m_discarded_tasks) };
        for (auto& task : discarded_tasks)
            task->discard();
    }
}

}
