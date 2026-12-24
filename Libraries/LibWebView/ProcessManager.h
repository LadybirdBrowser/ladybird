/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/Platform/ProcessStatistics.h>
#include <LibCore/Process.h>
#include <LibCore/Timer.h>
#include <LibWebView/ChildIdentity.h>
#include <LibWebView/Forward.h>
#include <LibWebView/Process.h>
#include <LibWebView/ProcessMonitor.h>
#include <LibWebView/ProcessType.h>

namespace WebView {

WEBVIEW_API Optional<ProcessType> process_type_from_name(StringView);
WEBVIEW_API StringView process_name_from_type(ProcessType type);

class WEBVIEW_API ProcessManager {
    AK_MAKE_NONCOPYABLE(ProcessManager);

public:
    AK_ALLOC_WITH_KMALLOC;

    ProcessManager();
    ~ProcessManager();

    // Gives the process its child ID and starts watching for its exit.
    ChildIdentity add_process(Process&&);
    void for_each_process(Function<void(Process&)>);
    void for_each_process_statistics(Function<void(Process&, Core::Platform::ProcessInfo const&)>);
    Optional<Process> remove_process(u64 child_id);
    void remove_all_processes();
#if defined(LADYBIRD_PGO_GENERATE)
    Vector<Core::Process> take_removed_processes() { return move(m_removed_processes); }
#endif
    Optional<Process&> find_process(pid_t);
    Optional<Process&> find_child(u64 child_id);
    ErrorOr<void> terminate_child(u64 child_id, Core::Process::TerminationMode);
    ErrorOr<void> watch_for_exit(Core::Process const&, Function<void()> on_exit);
    void cancel_forced_exit(u64 child_id);
    void force_exit_after_timeout(u64 child_id, int timeout_ms);
#if !defined(AK_OS_WINDOWS)
    void handle_exited_processes();
#endif

#if defined(AK_OS_MACH)
    void set_process_task_name_port(pid_t, Core::MachPort&&);
#endif

    void update_all_process_statistics();

    // The memory a WebContent process may use on this machine before it is ended. Zero means that there is no limit.
    static u64 default_web_content_memory_limit();
    // Ends each helper that uses more memory than the limit, so that one runaway process cannot take the machine
    // down. A helper that comes near the limit is reported first, so that it can be asked to release memory. A limit
    // of zero turns the check off.
    void set_web_content_memory_limit(u64 limit_in_bytes);
    // What a process uses, for display. Its memory is zero until it is known, where that takes a measurement off
    // the main thread.
    Optional<Core::Platform::ProcessResourceUsage> resource_usage(pid_t);

    Function<void(Process&)> on_process_added; // test-web
    Function<void(Process&&, Optional<int> exit_status)> on_process_exited;
    // Called when a helper comes near the memory limit, and again from time to time while it stays there.
    Function<void(Process&, u64 memory_usage_in_bytes)> on_process_near_memory_limit;
    // Called when a helper was ended for using more memory than the limit, before its exit is handled.
    Function<void(Process&, u64 memory_usage_in_bytes)> on_process_exceeded_memory_limit;

private:
    struct HelperAndMemoryUse {
        u64 child_id { 0 };
        pid_t pid { 0 };
        u64 memory_usage_in_bytes { 0 };
    };
    // What a measurement off the main thread comes back to. Only the main thread reads or writes its members.
    struct MemoryUseMeasurement : public AtomicRefCounted<MemoryUseMeasurement> {
        explicit MemoryUseMeasurement(ProcessManager& manager)
            : manager(&manager)
        {
        }

        ProcessManager* manager { nullptr };
        bool is_pending { false };
    };

    void verify_event_loop() const;
    void check_web_content_memory_use();
    u64 memory_limit_warning_threshold() const;
    void act_on_web_content_memory_use(Vector<HelperAndMemoryUse> const&);
    // Measures what each process uses on a thread of its own, and gives the results to the callback on the main
    // thread. Does nothing and returns false while the measurement before it is pending.
    using MemoryUseCallback = Function<void(ProcessManager&, Vector<Optional<u64>> const&)>;
    bool measure_memory_in_use(MemoryUseMeasurement&, Vector<pid_t>, MemoryUseCallback);
    // The memory to show for a process whose attributed memory is given. Empty until the process was measured.
    Optional<u64> memory_to_display(pid_t, u64 attributed_memory_bytes);

    Core::Platform::ProcessStatistics m_statistics;
#if defined(LADYBIRD_PGO_GENERATE)
    Vector<Core::Process> m_removed_processes;
#endif
    HashMap<u64, Process> m_processes;
    // NB: Exit notifications and statistics name processes by PID.
    HashMap<pid_t, u64> m_child_ids_by_pid;
    HashMap<u64, RefPtr<Core::Timer>> m_forced_exit_timers;
    HashMap<pid_t, Function<void()>> m_exit_callbacks;
    u64 m_web_content_memory_limit { 0 };
    RefPtr<Core::Timer> m_web_content_memory_limit_timer;
    // NB: A helper ended for its memory use stays in the table until its exit is handled.
    HashTable<u64> m_children_ended_for_memory_use;
    struct MemoryLimitWarning {
        // The helper is not asked to release memory again before this time.
        MonotonicTime next_time;
        // How long the helper had to wait this time, which is doubled for the next time.
        AK::Duration interval;
    };
    HashMap<u64, MemoryLimitWarning> m_memory_limit_warnings;
    NonnullRefPtr<MemoryUseMeasurement> m_memory_limit_measurement { make_ref_counted<MemoryUseMeasurement>(*this) };
    NonnullRefPtr<MemoryUseMeasurement> m_displayed_memory_measurement { make_ref_counted<MemoryUseMeasurement>(*this) };
    // What each process used when it was last measured for display. Empty for one that could not be measured.
    HashMap<pid_t, Optional<u64>> m_displayed_memory_in_use;
    Optional<MonotonicTime> m_displayed_memory_measured_at;
    u64 m_next_child_id { 1 };
    ProcessMonitor m_process_monitor;
    Core::EventLoop* m_creation_event_loop { &Core::EventLoop::current() };
};

}
