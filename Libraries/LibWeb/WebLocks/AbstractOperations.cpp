/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Function.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebLocks/AbstractOperations.h>
#include <LibWebCommon/WebLocks/WebLockMessages.h>

GC_UNTRACED_CAPTURE(Web::WebLocks::LockNotice);

namespace Web::WebLocks {

extern "C" {
void web_locks_queue_task(HTML::EnvironmentSettingsObject*, GC::Cell*, void (*steps)(void*));
void web_locks_queue_callback_task(WebIDL::CallbackType*, GC::Cell*, void (*steps)(void*));
void web_locks_request_lock(HTML::EnvironmentSettingsObject&, LockRequestId, FlatPtr name, bool is_shared, bool if_available, bool steal);
void web_locks_release_lock(HTML::EnvironmentSettingsObject&, LockRequestId);
void web_locks_query_locks(HTML::EnvironmentSettingsObject&, LockRequestId);
void web_locks_terminate_remaining_locks_and_requests(HTML::EnvironmentSettingsObject&);

struct LentLockInfo {
    Utf16String name;
    Utf16String client_id;
    bool is_shared { false };
};

void web_rust_web_locks_request_was_granted(LockRequestId);
void web_rust_web_locks_lock_is_not_available(LockRequestId);
void web_rust_web_locks_lock_was_stolen(LockRequestId);
void web_rust_web_locks_lock_was_released(LockRequestId);
void web_rust_web_locks_was_refused(LockRequestId);
void web_rust_web_locks_lock_state_was_snapshotted(LockRequestId, ReadonlySpan<LentLockInfo> held, ReadonlySpan<LentLockInfo> pending);
}

// https://w3c.github.io/web-locks/#lock-task-queue
static HTML::ParallelQueue& lock_task_queue()
{
    // A user agent has a lock task queue which is the result of starting a new parallel queue.
    // NB: A parallel queue queues tasks on the agent that uses it, so this is one queue per agent. The lock managers that
    //     agents share are in the browser process, and each agent acts on its own requests and locks from its own queue.
    auto& agent = HTML::surrounding_agent();
    if (!agent.lock_task_queue)
        agent.lock_task_queue = HTML::ParallelQueue::create();
    return *agent.lock_task_queue;
}

void web_locks_queue_task(HTML::EnvironmentSettingsObject* settings_object, GC::Cell* cell, void (*steps)(void*))
{
    lock_task_queue().enqueue(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *settings_object }, GC::Ref { *cell }, steps), [](auto& settings_object, auto& cell, auto& steps) {
        HTML::TemporaryExecutionContext execution_context { settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        steps(cell.ptr());
    }));
}

void web_locks_queue_callback_task(WebIDL::CallbackType* callback, GC::Cell* cell, void (*steps)(void*))
{
    HTML::queue_global_task(HTML::Task::Source::WebLocks, callback->callback_context(), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *callback }, GC::Ref { *cell }, steps), [](auto& callback, auto& cell, auto& steps) {
        HTML::TemporaryExecutionContext execution_context { callback->callback_context(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        steps(cell.ptr());
    }));
}

static void send_lock_command(HTML::EnvironmentSettingsObject& settings_object, decltype(LockCommand::operation) operation)
{
    settings_object.page().client().page_did_issue_web_lock_command({ settings_object.id(), move(operation) });
}

void web_locks_request_lock(HTML::EnvironmentSettingsObject& settings_object, LockRequestId id, FlatPtr name, bool is_shared, bool if_available, bool steal)
{
    send_lock_command(settings_object, RequestLock {
                                           .id = id,
                                           .name = Utf16String::from_raw(name),
                                           .mode = is_shared ? LockMode::Shared : LockMode::Exclusive,
                                           .if_available = if_available,
                                           .steal = steal,
                                       });
}

void web_locks_release_lock(HTML::EnvironmentSettingsObject& settings_object, LockRequestId id)
{
    send_lock_command(settings_object, ReleaseLock { id });
}

void web_locks_query_locks(HTML::EnvironmentSettingsObject& settings_object, LockRequestId id)
{
    send_lock_command(settings_object, QueryLocks { id });
}

void web_locks_terminate_remaining_locks_and_requests(HTML::EnvironmentSettingsObject& settings_object)
{
    send_lock_command(settings_object, TerminateRemainingLocksAndRequests {});
}

static Vector<LentLockInfo> lent_lock_infos(Vector<LockInfo> const& locks)
{
    Vector<LentLockInfo> lent_infos;
    lent_infos.ensure_capacity(locks.size());
    for (auto const& lock : locks)
        lent_infos.unchecked_append({ lock.name, Utf16String::from_utf8(lock.client_id.to_string()), lock.mode == LockMode::Shared });
    return lent_infos;
}

// NB: The steps for a notice enter the realms of the objects that they act on themselves.
static void act_on_lock_notice(LockNotice const& notice)
{
    notice.news.visit(
        [&](LockManagerSnapshot const& snapshot) {
            auto held = lent_lock_infos(snapshot.held);
            auto pending = lent_lock_infos(snapshot.pending);
            web_rust_web_locks_lock_state_was_snapshotted(notice.id, held, pending);
        },
        [&](LockEvent event) {
            switch (event) {
            case LockEvent::Granted:
                return web_rust_web_locks_request_was_granted(notice.id);
            case LockEvent::NotAvailable:
                return web_rust_web_locks_lock_is_not_available(notice.id);
            case LockEvent::Stolen:
                return web_rust_web_locks_lock_was_stolen(notice.id);
            case LockEvent::Released:
                return web_rust_web_locks_lock_was_released(notice.id);
            case LockEvent::Refused:
                return web_rust_web_locks_was_refused(notice.id);
            }
        });
}

void deliver_lock_notice(LockNotice notice)
{
    lock_task_queue().enqueue(GC::create_function(GC::Heap::the(), GC::captures(move(notice)), [](auto& notice) {
        act_on_lock_notice(notice);
    }));
}

}
