/*
 * Copyright (c) 2021-2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibWeb/HTML/EventLoop/Task.h>

namespace Web::HTML {

class TaskQueue : public GC::Cell {
    GC_CELL(TaskQueue, GC::Cell);
    GC_DECLARE_ALLOCATOR(TaskQueue);

public:
    explicit TaskQueue(HTML::EventLoop&);
    virtual ~TaskQueue() override;

    bool is_empty() const { return m_tasks.is_empty() && m_idle_tasks.is_empty(); }
    size_t size_slow() const { return m_tasks.size_slow() + m_idle_tasks.size_slow(); }

    bool has_runnable_tasks() const;
    bool has_tasks_that_may_belong_to(Page const&) const;
    void for_each_task(Function<void(HTML::Task const&)>) const;

    void add(GC::Ref<HTML::Task>);
    GC::Ptr<HTML::Task> take_first_runnable();

    void enqueue(GC::Ref<HTML::Task> task) { add(task); }

    void remove_tasks_matching(Function<bool(HTML::Task const&)>);

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-closing
    void discard_further_tasks() { m_discards_further_tasks = true; }

private:
    virtual void visit_edges(Visitor&) override;

    bool is_runnable_now(Task const&) const;
    void remove_without_running(Task::Queue&, Task&);
    void run_discard_steps();

    GC::Ref<HTML::EventLoop> m_event_loop;

    Task::Queue m_tasks;
    Task::Queue m_idle_tasks;
    GC::Ptr<HTML::Task const> m_last_added_task;
    Vector<GC::Ref<HTML::Task>> m_discarded_tasks;
    bool m_discards_further_tasks { false };
};

}
