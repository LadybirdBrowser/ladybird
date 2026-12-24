/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <AK/NeverDestroyed.h>
#include <AK/String.h>
#include <LibCore/File.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/Platform/ProcessStatistics.h>
#include <unistd.h>

namespace Core::Platform {

static auto user_hz = sysconf(_SC_CLK_TCK);
static auto ncpu_online = sysconf(_SC_NPROCESSORS_ONLN);

static Optional<ByteBuffer> read_process_file(pid_t pid, StringView name)
{
    auto file = Core::File::open(ByteString::formatted("/proc/{}/{}", pid, name), Core::File::OpenMode::Read);
    if (file.is_error())
        return {};
    auto contents = file.value()->read_until_eof();
    if (contents.is_error())
        return {};
    return contents.release_value();
}

static Optional<u64> memory_field_in_kib(StringView contents, StringView name)
{
    Optional<u64> kib;
    contents.for_each_split_view('\n', SplitBehavior::Nothing, [&](StringView line) {
        if (!line.starts_with(name))
            return;
        auto value = line.substring_view(name.length()).trim_whitespace();
        if (value.ends_with(" kB"sv))
            kib = value.substring_view(0, value.length() - 3).trim_whitespace().to_number<u64>();
    });
    return kib;
}

static Optional<u64> bytes_from_kib(Checked<u64> kib)
{
    kib *= 1024;
    if (kib.has_overflow())
        return {};
    return kib.value();
}

// What a process has in shared memory and in swap.
// NB: Shared memory counts in every process that maps it. Decoded images and backing stores live there, so leaving it
//     out would hide most of the memory a renderer spends on pixels.
static Optional<Checked<u64>> shared_and_swapped_memory_in_kib(StringView status)
{
    auto shared_memory_kib = memory_field_in_kib(status, "RssShmem:"sv);
    if (!shared_memory_kib.has_value())
        return {};
    Checked<u64> kib = *shared_memory_kib;
    // NB: A kernel without swap support may leave the line out.
    kib += memory_field_in_kib(status, "VmSwap:"sv).value_or(0);
    return kib;
}

// The memory a process keeps alive: its anonymous and shared memory pages, and what it has in swap. Pages of files are
// the page cache's, shared with every other process that maps the same libraries, so they are left out.
// NB: Pages freed with MADV_FREE stay counted until the kernel reclaims them. See attributed_memory_in_use_bytes().
static Optional<u64> own_memory_bytes(pid_t pid)
{
    auto status = read_process_file(pid, "status"sv);
    if (!status.has_value())
        return {};
    auto anonymous_kib = memory_field_in_kib(*status, "RssAnon:"sv);
    auto kib = shared_and_swapped_memory_in_kib(*status);
    if (!anonymous_kib.has_value() || !kib.has_value())
        return {};
    *kib += *anonymous_kib;
    return bytes_from_kib(*kib);
}

Optional<u64> attributed_memory_in_use_bytes(pid_t pid)
{
    // NB: The anonymous pages and the freed ones among them come from one walk of the process, so that the kernel
    //     taking freed pages meanwhile cannot make them count as in use.
    auto rollup = read_process_file(pid, "smaps_rollup"sv);
    auto status = read_process_file(pid, "status"sv);
    if (!rollup.has_value() || !status.has_value())
        return {};
    auto anonymous_kib = memory_field_in_kib(*rollup, "Anonymous:"sv);
    auto lazily_freed_kib = memory_field_in_kib(*rollup, "LazyFree:"sv);
    auto kib = shared_and_swapped_memory_in_kib(*status);
    if (!anonymous_kib.has_value() || !lazily_freed_kib.has_value() || !kib.has_value() || *lazily_freed_kib > *anonymous_kib)
        return {};
    *kib += *anonymous_kib - *lazily_freed_kib;
    return bytes_from_kib(*kib);
}

ErrorOr<void> update_process_statistics(ProcessStatistics& statistics)
{
    // Read the total time scheduled from /proc/stat, and each process's usage from /proc/pid/stat
    // Calculate the CPU percentage for each process based on the total time scheduled and the time spent in the process

    static NeverDestroyed<NonnullOwnPtr<Core::File>> proc_stat { TRY(Core::File::open("/proc/stat"sv, Core::File::OpenMode::Read)) };
    TRY((*proc_stat)->seek(0, SeekMode::SetPosition));

    char buf[1024] = {};
    auto buffer = Bytes { buf, sizeof(buf) };
    auto line = TRY((*proc_stat)->read_some(buffer));

    int user_time = 0;
    int system_time = 0;
    int idle_time = 0;
    int irq_time = 0;
    int softirq_time = 0;

    // user, nice (ignored), system, idle, iowait (ignored), irq, softirq, steal (ignored), guest (ignored), guest_nice (ignored)
    int res = sscanf(reinterpret_cast<char const*>(line.data()), "cpu %d %*d %d %d %*d %d %d", &user_time, &system_time, &idle_time, &irq_time, &softirq_time);
    if (res != 5)
        return Error::from_string_literal("Failed to parse /proc/stat");

    u64 const total_time_scheduled = user_time + system_time + idle_time + irq_time + softirq_time;
    float const total_time_scheduled_diff = total_time_scheduled - statistics.total_time_scheduled;
    statistics.total_time_scheduled = total_time_scheduled;

    for (auto& process : statistics.processes) {
        auto proc_pid_stat_or_error = Core::File::open(MUST(String::formatted("/proc/{}/stat", process->pid)), Core::File::OpenMode::Read);
        if (proc_pid_stat_or_error.is_error()) {
            // FIXME: Remove stale process from process list?
            continue;
        }
        auto proc_pid_stat = proc_pid_stat_or_error.release_value();
        line = TRY(proc_pid_stat->read_some(buffer));

        // We only care about fields 14 (utime) and 15 (stime)
        unsigned long utime = 0;
        unsigned long stime = 0;
        //                                                        1   2   3   4   5   6   7   8   9   10  11  12  13  14* 15*
        res = sscanf(reinterpret_cast<char const*>(line.data()), "%*d %*s %*c %*d %*d %*d %*d %*d %*u %*u %*u %*u %*u %lu %lu", &utime, &stime);
        if (res != 2)
            return Error::from_string_literal("Failed to parse /proc/pid/stat");

        if (auto footprint = own_memory_bytes(process->pid); footprint.has_value())
            process->memory_usage_bytes = *footprint;

        u64 const time_process = utime + stime;
        float const time_scheduled_diff = time_process - process->time_spent_in_process;
        process->time_spent_in_process = time_process;

        process->cpu_percent = 0.0;
        if (total_time_scheduled_diff > 0) {
            process->cpu_percent = time_scheduled_diff / (total_time_scheduled_diff / ncpu_online) * 100.0f;
        }
    }

    return {};
}

Optional<ProcessResourceUsage> process_resource_usage(ProcessInfo const& process)
{
    auto stat_file = Core::File::open(MUST(String::formatted("/proc/{}/stat", process.pid)), Core::File::OpenMode::Read);
    if (stat_file.is_error())
        return {};
    auto contents = stat_file.value()->read_until_eof();
    if (contents.is_error())
        return {};
    auto text = StringView(contents.value());
    auto closing_parenthesis = text.find_last(')');
    if (!closing_parenthesis.has_value())
        return {};
    auto fields = text.substring_view(*closing_parenthesis + 2).split_view(' ');
    if (fields.size() < 13)
        return {};
    auto user = fields[11].to_number<u64>();
    auto system = fields[12].to_number<u64>();
    if (!user.has_value() || !system.has_value() || user_hz <= 0)
        return {};
    auto memory = own_memory_bytes(process.pid);
    if (!memory.has_value())
        return {};
    Checked<u64> cpu_time = *user;
    cpu_time += *system;
    cpu_time *= 1'000'000;
    if (cpu_time.has_overflow())
        return {};
    return ProcessResourceUsage { cpu_time.value() / user_hz, *memory };
}

}
