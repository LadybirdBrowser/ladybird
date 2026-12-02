/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/Platform/ProcessStatistics.h>

#include <AK/Windows.h>
#include <psapi.h>

namespace Core::Platform {

namespace {

struct MemoryCounters : PROCESS_MEMORY_COUNTERS_EX {
    SIZE_T PrivateWorkingSetSize;
    ULONG64 SharedCommitUsage;
};

}

static u64 microseconds_from_file_time(FILETIME time)
{
    ULARGE_INTEGER value {};
    value.LowPart = time.dwLowDateTime;
    value.HighPart = time.dwHighDateTime;
    return value.QuadPart / 10;
}

static Optional<ProcessResourceUsage> resource_usage_of(pid_t pid)
{
    auto* process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, static_cast<DWORD>(pid));
    if (!process)
        return {};
    ScopeGuard close_process = [&] { CloseHandle(process); };

    FILETIME creation_time {};
    FILETIME exit_time {};
    FILETIME kernel_time {};
    FILETIME user_time {};
    if (!GetProcessTimes(process, &creation_time, &exit_time, &kernel_time, &user_time))
        return {};

    MemoryCounters counters {};
    auto* counters_pointer = reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters);
    if (!GetProcessMemoryInfo(process, counters_pointer, sizeof(counters))) {
        counters = {};
        if (!GetProcessMemoryInfo(process, counters_pointer, sizeof(PROCESS_MEMORY_COUNTERS_EX)))
            return {};
    }

    return ProcessResourceUsage {
        microseconds_from_file_time(kernel_time) + microseconds_from_file_time(user_time),
        static_cast<u64>(counters.PrivateUsage) + counters.SharedCommitUsage,
    };
}

ErrorOr<void> update_process_statistics(ProcessStatistics& statistics)
{
    auto now = static_cast<u64>(MonotonicTime::now().nanoseconds() / 1000);
    auto elapsed_microseconds = statistics.total_time_scheduled == 0 ? 0 : now - statistics.total_time_scheduled;
    statistics.total_time_scheduled = now;

    for (auto& process : statistics.processes) {
        auto usage = resource_usage_of(process->pid);
        if (!usage.has_value()) {
            process->reset_cpu_time();
            continue;
        }

        process->memory_usage_bytes = usage->attributed_memory_bytes;

        auto cpu_time = usage->cpu_time_microseconds;
        auto cpu_time_since_last_update = cpu_time > process->time_spent_in_process ? cpu_time - process->time_spent_in_process : 0;
        process->time_spent_in_process = cpu_time;

        process->cpu_percent = 0.0f;
        if (elapsed_microseconds > 0)
            process->cpu_percent = 100.0f * static_cast<float>(cpu_time_since_last_update) / static_cast<float>(elapsed_microseconds);
    }

    return {};
}

Optional<ProcessResourceUsage> process_resource_usage(ProcessInfo const& process)
{
    return resource_usage_of(process.pid);
}

}
