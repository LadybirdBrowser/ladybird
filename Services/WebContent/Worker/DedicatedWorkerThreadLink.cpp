/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibWeb/Compositor/RenderClock.h>
#include <LibWeb/HTML/Scripting/ScriptAbortHandle.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/WebLocks/AbstractOperations.h>
#include <LibWeb/WebRTC/OutgoingAudioSender.h>
#include <WebContent/Worker/ConnectionFromClient.h>
#include <WebContent/Worker/DedicatedWorkerThreadLink.h>

namespace WebWorker {

NonnullRefPtr<DedicatedWorkerThreadLink> DedicatedWorkerThreadLink::create(Web::HTML::WorkerAgentOwnerToken owner_token, Optional<Web::CompositorContextId> display_tick_context_id)
{
    return adopt_ref(*new DedicatedWorkerThreadLink(owner_token, display_tick_context_id));
}

DedicatedWorkerThreadLink::DedicatedWorkerThreadLink(Web::HTML::WorkerAgentOwnerToken owner_token, Optional<Web::CompositorContextId> display_tick_context_id)
    : m_owner_token(owner_token)
    , m_display_tick_context_id(display_tick_context_id)
    , m_owner_event_loop(Core::EventLoop::current_weak())
{
}

DedicatedWorkerThreadLink::~DedicatedWorkerThreadLink() = default;

void DedicatedWorkerThreadLink::attach_worker_connection(ConnectionFromClient& connection)
{
    m_worker_connection = &connection;
    auto worker_lock_agent_id = Web::WebLocks::lock_agent_id();

    MutexLocker locker(m_mutex);
    m_worker_event_loop = Core::EventLoop::current_weak();
    m_worker_script_abort_handle = connection.script_abort_handle();
    m_worker_lock_agent_id = worker_lock_agent_id;
    for (auto& task : m_tasks_posted_before_worker_attached)
        Core::deferred_invoke(run_on_attached_worker_connection(move(task)));
    m_tasks_posted_before_worker_attached.clear();
}

void DedicatedWorkerThreadLink::detach_worker_connection()
{
    m_worker_connection = nullptr;
    if (m_display_tick_context_id.has_value())
        Web::Compositor::RenderClock::the().stop_waiting_for_display_tick(*this);
}

bool DedicatedWorkerThreadLink::wait_for_display_tick()
{
    if (!m_display_tick_context_id.has_value() || !m_worker_connection)
        return false;
    Web::Compositor::RenderClock::the().wait_for_display_tick(*m_display_tick_context_id, *this);
    return true;
}

Function<void()> DedicatedWorkerThreadLink::run_on_attached_worker_connection(WorkerConnectionTask task)
{
    return [link = NonnullRefPtr { *this }, task = move(task)] {
        if (link->m_worker_connection)
            task(*link->m_worker_connection);
    };
}

void DedicatedWorkerThreadLink::post_to_worker(WorkerConnectionTask task)
{
    MutexLocker locker(m_mutex);
    if (!m_worker_event_loop) {
        m_tasks_posted_before_worker_attached.append(move(task));
        return;
    }
    m_worker_event_loop->deferred_invoke(run_on_attached_worker_connection(move(task)));
}

void DedicatedWorkerThreadLink::post_to_owner(Function<void()> function)
{
    m_owner_event_loop->deferred_invoke(move(function));
}

void DedicatedWorkerThreadLink::terminate()
{
    RefPtr<Web::HTML::ScriptAbortHandle> worker_script_abort_handle;
    u64 worker_lock_agent_id = 0;
    {
        MutexLocker locker(m_mutex);
        worker_script_abort_handle = m_worker_script_abort_handle;
        worker_lock_agent_id = m_worker_lock_agent_id;
    }
    if (worker_script_abort_handle)
        worker_script_abort_handle->abort_script();

    // NB: The worker may be stuck in script and never get to close, so its locks go from here.
    if (worker_lock_agent_id != 0)
        Web::WebLocks::terminate_remaining_locks_and_requests(worker_lock_agent_id);

    post_to_worker([](ConnectionFromClient& connection) {
        connection.close_worker();
    });
}

void DedicatedWorkerThreadLink::report_script_load_failure_to_owner()
{
    post_to_owner([owner_token = m_owner_token] {
        Web::HTML::WorkerAgentParent::did_fail_loading_worker_script(owner_token);
    });
}

void DedicatedWorkerThreadLink::report_exception_to_owner(Utf16String message, Utf16String filename, u32 lineno, u32 colno)
{
    post_to_owner([owner_token = m_owner_token, message = move(message), filename = move(filename), lineno, colno] mutable {
        Web::HTML::WorkerAgentParent::did_report_worker_exception(owner_token, move(message), move(filename), lineno, colno);
    });
}

void DedicatedWorkerThreadLink::report_content_security_policy_violation_to_owner(u64 policy_index, String effective_directive, URL::URL const& resource)
{
    auto resource_without_thread_unsafe_blob_url_entry = resource;
    resource_without_thread_unsafe_blob_url_entry.set_blob_url_entry({});
    post_to_owner([owner_token = m_owner_token, policy_index, effective_directive = move(effective_directive), resource = move(resource_without_thread_unsafe_blob_url_entry)] mutable {
        Web::HTML::WorkerAgentParent::did_report_content_security_policy_violation(owner_token, policy_index, move(effective_directive), move(resource));
    });
}

void DedicatedWorkerThreadLink::report_close_to_owner()
{
    post_to_owner([owner_token = m_owner_token] {
        Web::HTML::WorkerAgentParent::did_close_worker(owner_token);
    });
}

void DedicatedWorkerThreadLink::report_death_to_owner()
{
    post_to_owner([owner_token = m_owner_token] {
        Web::HTML::WorkerAgentParent::did_worker_agent_die(owner_token);
    });
}

void DedicatedWorkerThreadLink::rtc_transform_init(u64 transform_id, Web::HTML::SerializedTransferRecord options_record)
{
    post_to_worker([transform_id, options_record = move(options_record)](ConnectionFromClient& connection) mutable {
        connection.rtc_transform_init(transform_id, move(options_record));
    });
}

void DedicatedWorkerThreadLink::rtc_transform_teardown(u64 transform_id)
{
    post_to_worker([transform_id](ConnectionFromClient& connection) {
        connection.rtc_transform_teardown(transform_id);
    });
}

void DedicatedWorkerThreadLink::rtc_transform_encoded_frame(u64 transform_id, Web::WebRTC::EncodedFrame frame)
{
    post_to_worker([transform_id, frame = move(frame)](ConnectionFromClient& connection) mutable {
        connection.rtc_transform_encoded_frame(transform_id, move(frame));
    });
}

void DedicatedWorkerThreadLink::rtc_transform_send_audio_through(u64 transform_id, NonnullRefPtr<Web::WebRTC::OutgoingAudioSender> sender)
{
    post_to_worker([transform_id, sender = move(sender)](ConnectionFromClient& connection) {
        connection.rtc_transform_send_audio_through(transform_id, sender);
    });
}

void DedicatedWorkerThreadLink::did_write_rtc_transform_encoded_frame(u64 transform_id, Web::WebRTC::EncodedFrame frame)
{
    if (!m_worker_connection)
        return;
    if (auto sender = m_worker_connection->audio_sender_of_rtc_transform(transform_id)) {
        sender->send_transformed_frame(transform_id, frame);
        return;
    }
    post_to_owner([owner_token = m_owner_token, transform_id, frame = move(frame)]() mutable {
        Web::HTML::WorkerAgentParent::did_write_rtc_transform_encoded_frame(owner_token, transform_id, move(frame));
    });
}

void DedicatedWorkerThreadLink::display_ticked()
{
    post_to_worker([](ConnectionFromClient& connection) {
        connection.display_ticked();
    });
}

void DedicatedWorkerThreadLink::display_tick_was_refused()
{
    post_to_worker([](ConnectionFromClient& connection) {
        connection.display_tick_was_refused();
    });
}

}
