/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumberFormat.h>
#include <AK/NumericLimits.h>
#include <AK/String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibIPC/Connection.h>
#include <LibThreading/Thread.h>
#include <LibWebView/ProcessManager.h>

namespace WebView {

Optional<ProcessType> process_type_from_name(StringView name)
{
    if (name == "ladybird"sv)
        return ProcessType::UI;
    if (name == "ladybird-hub"sv)
        return ProcessType::Hub;
    if (name == "ladybird-gpu"sv)
        return ProcessType::Compositor;
    if (name == "ladybird-render"sv)
        return ProcessType::WebContent;
    if (name == "ladybird-net"sv)
        return ProcessType::RequestServer;
    if (name == "ladybird-image"sv)
        return ProcessType::ImageDecoder;
    if (name == "ladybird-media"sv)
        return ProcessType::MediaServer;
    if (name == "ladybird-audio"sv)
        return ProcessType::AudioServer;
    if (name == "ladybird-camera"sv)
        return ProcessType::CameraServer;
    if (name == "ladybird-screen"sv)
        return ProcessType::ScreenCaptureServer;
    if (name == "ladybird-video"sv)
        return ProcessType::VideoDecoderServer;
    if (name == "ladybird-webrtc"sv)
        return ProcessType::WebRTCClient;

    return {};
}

// NB: Processes are named after their executables, so that these names match the ones that ps and top show. The one
//     exception is the Browser type, which has no executable of its own. The Hub reports its crashes as the Browser,
//     which is named ladybird like the UI.
StringView process_name_from_type(ProcessType type)
{
    switch (type) {
    case ProcessType::Browser:
    case ProcessType::UI:
        return "ladybird"sv;
    case ProcessType::Hub:
        return "ladybird-hub"sv;
    case ProcessType::Compositor:
        return "ladybird-gpu"sv;
    case ProcessType::WebContent:
        return "ladybird-render"sv;
    case ProcessType::RequestServer:
        return "ladybird-net"sv;
    case ProcessType::ImageDecoder:
        return "ladybird-image"sv;
    case ProcessType::MediaServer:
        return "ladybird-media"sv;
    case ProcessType::AudioServer:
        return "ladybird-audio"sv;
    case ProcessType::CameraServer:
        return "ladybird-camera"sv;
    case ProcessType::ScreenCaptureServer:
        return "ladybird-screen"sv;
    case ProcessType::VideoDecoderServer:
        return "ladybird-video"sv;
    case ProcessType::WebRTCClient:
        return "ladybird-webrtc"sv;
    }
    VERIFY_NOT_REACHED();
}

ProcessManager::ProcessManager()
    : on_process_added([](Process&) { })
    , on_process_exited([](Process&&, Optional<int>) { })
    , on_process_near_memory_limit([](Process&, u64) { })
    , on_process_exceeded_memory_limit([](Process&, u64) { })
    , m_process_monitor(ProcessMonitor([this](pid_t pid, Optional<int> exit_status) {
        auto child_id = m_child_ids_by_pid.get(pid);
        if (!child_id.has_value()) {
            if (auto on_exit = m_exit_callbacks.take(pid); on_exit.has_value())
                (*on_exit)();
            return;
        }
        if (auto process = remove_process(*child_id); process.has_value()) {
            process->save_crash_report(exit_status);
            on_process_exited(process.release_value(), exit_status);
        }
    }))
{
    add_process(Process::for_browser());

#ifdef AK_OS_MACH
    mach_port_t task_name_port = MACH_PORT_NULL;
    auto res = task_get_special_port(mach_task_self(), TASK_NAME_PORT, &task_name_port);
    VERIFY(res == KERN_SUCCESS);
    set_process_task_name_port(getpid(), Core::MachPort::adopt_right(task_name_port, Core::MachPort::PortRight::Send));
#endif
}

ProcessManager::~ProcessManager()
{
    m_memory_limit_measurement->manager = nullptr;
    m_displayed_memory_measurement->manager = nullptr;
}

Optional<Process&> ProcessManager::find_process(pid_t pid)
{
    verify_event_loop();
    auto child_id = m_child_ids_by_pid.get(pid);
    if (!child_id.has_value())
        return {};
    return m_processes.get(*child_id);
}

Optional<Process&> ProcessManager::find_child(u64 child_id)
{
    verify_event_loop();
    return m_processes.get(child_id);
}

ChildIdentity ProcessManager::add_process(WebView::Process&& process)
{
    verify_event_loop();
    auto pid = process.pid();
    u64 child_id = 0;
    if (process.type() != ProcessType::Browser) {
        VERIFY(m_next_child_id < NumericLimits<u64>::max());
        child_id = m_next_child_id++;
    }
    process.did_register({}, child_id);
    on_process_added(process);
    VERIFY(m_processes.set(child_id, move(process)) == AK::HashSetResult::InsertedNewEntry);
    VERIFY(m_child_ids_by_pid.set(pid, child_id) == AK::HashSetResult::InsertedNewEntry);
    m_statistics.processes.append(make<Core::Platform::ProcessInfo>(pid));
    if (auto core_process = m_processes.get(child_id)->core_process(); core_process.has_value()) {
        if (auto result = m_process_monitor.add_process(*core_process); result.is_error())
            warnln("Could not watch process {} for its exit: {}", pid, result.error());
    }
    return { child_id, pid };
}

ErrorOr<void> ProcessManager::terminate_child(u64 child_id, Core::Process::TerminationMode mode)
{
    verify_event_loop();
    // NB: Child ID zero is the browser itself.
    auto process = child_id != 0 ? find_child(child_id) : OptionalNone {};
    if (!process.has_value())
        return Error::from_errno(ESRCH);
    // NB: The process is still in the table, so its exit has not been handled yet. On POSIX it has not been reaped, so
    //     its PID cannot belong to another process yet. On Windows it is ended through the handle that its record holds.
    return process->terminate(mode);
}

#if !defined(AK_OS_WINDOWS)
void ProcessManager::handle_exited_processes()
{
    verify_event_loop();
    m_process_monitor.handle_exited_processes();
}
#endif

// A child that is no helper, such as a program that an extension has the browser start. It is reaped with the helpers,
// so only the callback tells that its PID no longer names it.
ErrorOr<void> ProcessManager::watch_for_exit(Core::Process const& process, Function<void()> on_exit)
{
    verify_event_loop();
    TRY(m_process_monitor.add_process(process));
    m_exit_callbacks.set(process.pid(), move(on_exit));
    return {};
}

void ProcessManager::for_each_process(Function<void(Process&)> callback)
{
    verify_event_loop();
    for (auto& entry : m_processes)
        callback(entry.value);
}

void ProcessManager::for_each_process_statistics(Function<void(Process&, Core::Platform::ProcessInfo const&)> callback)
{
    verify_event_loop();
    m_statistics.for_each_process([&](auto const& process) {
        auto process_handle = find_process(process.pid);
        if (!process_handle.has_value())
            return;

        callback(*process_handle, process);
    });
}

#if defined(AK_OS_MACH)
void ProcessManager::set_process_task_name_port(pid_t pid, Core::MachPort&& port)
{
    verify_event_loop();
    for (auto const& info : m_statistics.processes) {
        if (info->pid == pid) {
            info->task_name_port = move(port);
            return;
        }
    }
}
#endif

Optional<Process> ProcessManager::remove_process(u64 child_id)
{
    verify_event_loop();
    cancel_forced_exit(child_id);
    m_children_ended_for_memory_use.remove(child_id);
    m_memory_limit_warnings.remove(child_id);
    auto process = m_processes.take(child_id);
    if (!process.has_value())
        return {};
    auto pid = process->pid();
    m_child_ids_by_pid.remove(pid);
    m_displayed_memory_in_use.remove(pid);
    m_statistics.processes.remove_first_matching([&](auto const& info) {
        return (info->pid == pid);
    });
    return process;
}

void ProcessManager::remove_all_processes()
{
    verify_event_loop();

    // NB: Shutting down a connection runs its die() handler, which looks up its process, for example to end a worker
    //     that did not notice the connection closing. Shut the connections down while the table is intact.
    Vector<u64> child_ids;
    child_ids.ensure_capacity(m_processes.size());
    for (auto const& entry : m_processes)
        child_ids.unchecked_append(entry.key);
    for (auto child_id : child_ids) {
        auto process = m_processes.get(child_id);
        if (!process.has_value())
            continue;
        if (auto connection = process->client<IPC::ConnectionBase>())
            connection->shutdown();
    }

    // Destroying a process may run a die() handler too, so take the processes out first. Lookups then see an empty
    // table rather than one being destroyed.
    m_child_ids_by_pid.clear();
    auto processes = move(m_processes);
#if defined(LADYBIRD_PGO_GENERATE)
    for (auto& entry : processes) {
        if (auto process = entry.value.take_core_process({}); process.has_value())
            m_removed_processes.append(process.release_value());
    }
#endif
    processes.clear();
}

void ProcessManager::cancel_forced_exit(u64 child_id)
{
    verify_event_loop();
    if (auto timer = m_forced_exit_timers.take(child_id); timer.has_value())
        (*timer)->stop();
}

void ProcessManager::force_exit_after_timeout(u64 child_id, int timeout_ms)
{
    verify_event_loop();
    if (!m_processes.contains(child_id))
        return;
    if (m_forced_exit_timers.contains(child_id))
        return;

    auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(timeout_ms), [this, child_id] {
        m_forced_exit_timers.remove(child_id);
        auto process = m_processes.get(child_id);
        if (!process.has_value())
            return;

        auto pid = process->pid();
        dbgln("Force-killing unresponsive {} process {}", process_name_from_type(process->type()), pid);
        auto result = terminate_child(child_id, Core::Process::TerminationMode::Forceful);
        if (result.is_error())
            dbgln("Failed to force-kill process {}: {}", pid, result.error());
    });
    timer->start();
    m_forced_exit_timers.set(child_id, move(timer));
}

void ProcessManager::update_all_process_statistics()
{
    verify_event_loop();
    (void)update_process_statistics(m_statistics);
    // NB: A process that is not measured yet shows its attributed memory until then.
    for (auto& process : m_statistics.processes)
        process->memory_usage_bytes = memory_to_display(process->pid, process->memory_usage_bytes).value_or(process->memory_usage_bytes);
}

u64 ProcessManager::default_web_content_memory_limit()
{
#if defined(HAS_ADDRESS_SANITIZER)
    // NB: A sanitizer multiplies the memory a helper uses, so the limit would end helpers that behave correctly.
    return 0;
#else
    // A page that needs this much memory is almost always a runaway one. A machine with more memory can let a page
    // go further before the rest of the system suffers, and a machine with little memory suffers long before one
    // helper uses all of it.
    auto physical_memory = Core::System::physical_memory_bytes();
    auto limit = physical_memory > 16 * GiB ? 16 * GiB : 8 * GiB;
    return min(limit, physical_memory / 2);
#endif
}

void ProcessManager::set_web_content_memory_limit(u64 limit_in_bytes)
{
    verify_event_loop();
    m_web_content_memory_limit = limit_in_bytes;
    if (limit_in_bytes == 0) {
        if (m_web_content_memory_limit_timer)
            m_web_content_memory_limit_timer->stop();
        return;
    }

    // NB: A runaway helper can grow by gigabytes per second, so a long interval would let it pass the limit by far.
    static constexpr auto check_interval = AK::Duration::from_seconds(2);
    if (!m_web_content_memory_limit_timer) {
        m_web_content_memory_limit_timer = Core::Timer::create_repeating(check_interval, [this] {
            check_web_content_memory_use();
        });
    }
    m_web_content_memory_limit_timer->start();
}

void ProcessManager::check_web_content_memory_use()
{
    verify_event_loop();

    Vector<HelperAndMemoryUse> helpers;
    Vector<HelperAndMemoryUse> helpers_to_measure;
    for (auto const& info : m_statistics.processes) {
        // NB: Child ID zero is the browser itself.
        auto child_id = m_child_ids_by_pid.get(info->pid);
        if (!child_id.has_value() || *child_id == 0 || m_children_ended_for_memory_use.contains(*child_id))
            continue;
        // NB: Only WebContent has a limit for now. The other helpers serve every tab, so ending one of them would
        //     disturb all tabs, and none of them can tell the user why it was ended.
        if (auto process = find_child(*child_id); !process.has_value() || process->type() != ProcessType::WebContent)
            continue;
        auto usage = Core::Platform::process_resource_usage(*info);
        if (!usage.has_value())
            continue;
        // NB: Where this counts memory that the helper has freed, it can only be too high. Leaving that memory out is
        //     slow, so only a helper that this puts near the limit is measured.
        auto needs_measurement = Core::Platform::attributed_memory_counts_freed_memory && usage->attributed_memory_bytes > memory_limit_warning_threshold();
        auto& list = needs_measurement ? helpers_to_measure : helpers;
        list.append({ *child_id, info->pid, usage->attributed_memory_bytes });
    }
    act_on_web_content_memory_use(helpers);

    if (helpers_to_measure.is_empty())
        return;
    Vector<pid_t> pids;
    for (auto const& helper : helpers_to_measure)
        pids.append(helper.pid);
    // NB: Without a measurement, the helpers wait for the next check.
    measure_memory_in_use(m_memory_limit_measurement, move(pids), [helpers = move(helpers_to_measure)](ProcessManager& manager, Vector<Optional<u64>> const& in_use) mutable {
        for (size_t i = 0; i < helpers.size(); ++i) {
            // NB: A helper that cannot be measured keeps the number that can be too high, so that the limit still
            //     holds for it.
            if (in_use[i].has_value())
                helpers[i].memory_usage_in_bytes = *in_use[i];
            else if (static bool was_reported = false; !exchange(was_reported, true))
                dbgln("Cannot tell the memory that process {} uses from what it has freed", helpers[i].pid);
        }
        manager.act_on_web_content_memory_use(helpers);
    });
}

bool ProcessManager::measure_memory_in_use(MemoryUseMeasurement& measurement, Vector<pid_t> pids, MemoryUseCallback on_done)
{
    if (measurement.is_pending)
        return false;
    // NB: A thread of its own, so that a runaway helper is never ended late because other work keeps a pool busy.
    auto thread = Threading::Thread::construct("Memory use"sv, [pids = move(pids), measurement = NonnullRefPtr { measurement }, on_done = move(on_done), event_loop = Core::EventLoop::current_weak()] mutable -> intptr_t {
        Vector<Optional<u64>> in_use;
        for (auto pid : pids)
            in_use.append(Core::Platform::attributed_memory_in_use_bytes(pid));
        event_loop->deferred_invoke([in_use = move(in_use), measurement = move(measurement), on_done = move(on_done)] mutable {
            measurement->is_pending = false;
            if (measurement->manager)
                on_done(*measurement->manager, in_use);
        });
        return 0;
    });
    if (thread->try_start().is_error())
        return false;
    thread->detach();
    measurement.is_pending = true;
    return true;
}

Optional<u64> ProcessManager::memory_to_display(pid_t pid, u64 attributed_memory_bytes)
{
    if (!Core::Platform::attributed_memory_counts_freed_memory)
        return attributed_memory_bytes;

    // NB: A measurement walks every page of every process, so the displays share one that is a little old.
    static constexpr auto measurement_interval = AK::Duration::from_seconds(2);
    // After this long without a display, what the processes used then says nothing about now.
    static constexpr auto measurement_lifetime = AK::Duration::from_seconds(6);
    auto now = MonotonicTime::now();
    // NB: A measurement that takes long is not a reason to show nothing meanwhile.
    if (m_displayed_memory_measured_at.has_value() && now - *m_displayed_memory_measured_at > measurement_lifetime && !m_displayed_memory_measurement->is_pending)
        m_displayed_memory_in_use.clear();

    auto in_use = m_displayed_memory_in_use.get(pid);
    auto is_measurement_due = !m_displayed_memory_measured_at.has_value() || now - *m_displayed_memory_measured_at > measurement_interval;
    if (is_measurement_due && !m_displayed_memory_measurement->is_pending) {
        Vector<pid_t> pids;
        Vector<Optional<u64>> child_ids;
        for (auto const& info : m_statistics.processes) {
            pids.append(info->pid);
            child_ids.append(m_child_ids_by_pid.get(info->pid));
        }
        // NB: Without a thread, the attributed memory is all there is to show.
        auto did_start = measure_memory_in_use(m_displayed_memory_measurement, pids, [pids, child_ids = move(child_ids)](ProcessManager& manager, Vector<Optional<u64>> const& in_use) {
            manager.m_displayed_memory_in_use.clear();
            for (size_t i = 0; i < pids.size(); ++i) {
                // NB: A process that went away meanwhile must not leave a number for the next one with its PID.
                if (child_ids[i].has_value() && manager.m_child_ids_by_pid.get(pids[i]) == child_ids[i])
                    manager.m_displayed_memory_in_use.set(pids[i], in_use[i]);
            }
            manager.m_displayed_memory_measured_at = MonotonicTime::now();
        });
        if (!did_start)
            return in_use.has_value() ? in_use->value_or(attributed_memory_bytes) : attributed_memory_bytes;
    }
    // NB: A new process waits for the next measurement.
    if (!in_use.has_value())
        return {};
    // NB: A process that cannot be measured shows its attributed memory, which is all there is to know about it.
    return in_use->value_or(attributed_memory_bytes);
}

u64 ProcessManager::memory_limit_warning_threshold() const
{
    // A helper this near the limit is asked to release memory, so that a page that only holds much garbage or many
    // caches does not have to be ended. The limit itself is not relaxed for it: a runaway helper does not shrink,
    // and waiting for it would only let it grow further.
    return m_web_content_memory_limit / 4 * 3;
}

void ProcessManager::act_on_web_content_memory_use(Vector<HelperAndMemoryUse> const& helpers)
{
    verify_event_loop();
    // NB: A measurement can finish after the limit was turned off.
    if (m_web_content_memory_limit == 0)
        return;

    // NB: Releasing memory is costly for a helper, and one that stays near the limit most likely has nothing left to
    //     release. It is asked again, but each time after twice the wait, until it has been well below the limit for
    //     a while.
    static constexpr auto first_warning_interval = AK::Duration::from_seconds(10);
    static constexpr auto longest_warning_interval = AK::Duration::from_seconds(640);

    Vector<HelperAndMemoryUse> helpers_near_limit;
    Vector<HelperAndMemoryUse> helpers_over_limit;
    auto now = MonotonicTime::now_coarse();
    for (auto const& helper : helpers) {
        // NB: A measurement can finish after the helper went away.
        if (!find_child(helper.child_id).has_value() || m_children_ended_for_memory_use.contains(helper.child_id))
            continue;
        if (helper.memory_usage_in_bytes > m_web_content_memory_limit) {
            helpers_over_limit.append(helper);
            continue;
        }
        auto warning = m_memory_limit_warnings.get(helper.child_id);
        if (helper.memory_usage_in_bytes <= memory_limit_warning_threshold()) {
            // NB: A helper that only dipped below the threshold keeps its wait, so that one that goes back and forth
            //     across the threshold is not asked each time it crosses.
            if (warning.has_value() && now >= warning->next_time + warning->interval)
                m_memory_limit_warnings.remove(helper.child_id);
            continue;
        }
        if (warning.has_value() && now < warning->next_time)
            continue;
        auto interval = warning.has_value() ? min(warning->interval + warning->interval, longest_warning_interval) : first_warning_interval;
        m_memory_limit_warnings.set(helper.child_id, { now + interval, interval });
        helpers_near_limit.append(helper);
    }

    for (auto const& helper : helpers_near_limit) {
        auto process = find_child(helper.child_id);
        if (!process.has_value())
            continue;
        dbgln("{} process {} is near its memory limit: it uses {}, and the limit is {}", process_name_from_type(process->type()), process->pid(), human_readable_size(helper.memory_usage_in_bytes), human_readable_size(m_web_content_memory_limit));
        on_process_near_memory_limit(*process, helper.memory_usage_in_bytes);
    }

    // The callback may change the process table, so each helper is looked up again.
    for (auto const& helper : helpers_over_limit) {
        auto process = find_child(helper.child_id);
        if (!process.has_value())
            continue;
        warnln("Ending {} process {}: it uses {} of memory, and the limit is {}", process_name_from_type(process->type()), process->pid(), human_readable_size(helper.memory_usage_in_bytes), human_readable_size(m_web_content_memory_limit));
        // NB: The exit is handled in a later task, so the process is still in the table for the callback. A helper
        //     that could not be ended is not reported, or a later crash of it would be blamed on its memory use. It
        //     is not remembered either, so the next check tries again.
        if (auto result = terminate_child(helper.child_id, Core::Process::TerminationMode::Forceful); result.is_error()) {
            warnln("Failed to end process over its memory limit: {}", result.error());
            continue;
        }
        m_children_ended_for_memory_use.set(helper.child_id);
        on_process_exceeded_memory_limit(*process, helper.memory_usage_in_bytes);
    }
}

void ProcessManager::verify_event_loop() const
{
    if (Core::EventLoop::is_running())
        VERIFY(&Core::EventLoop::current() == m_creation_event_loop);
}

Optional<Core::Platform::ProcessResourceUsage> ProcessManager::resource_usage(pid_t pid)
{
    verify_event_loop();
    for (auto const& process : m_statistics.processes) {
        if (process->pid != pid)
            continue;
        auto usage = Core::Platform::process_resource_usage(*process);
        if (!usage.has_value())
            return {};
        // NB: A process that is not measured yet has no memory to show. With its attributed memory, a peak would keep
        //     what the process had freed before its first measurement.
        usage->attributed_memory_bytes = memory_to_display(pid, usage->attributed_memory_bytes).value_or(0);
        return usage;
    }
    return {};
}

}
