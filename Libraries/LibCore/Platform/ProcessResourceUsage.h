/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibCore/Platform/ProcessStatistics.h>

namespace Core::Platform {

struct ProcessResourceUsage {
    u64 cpu_time_microseconds { 0 };
    u64 attributed_memory_bytes { 0 };
};

CORE_API Optional<ProcessResourceUsage> process_resource_usage(ProcessInfo const&);

// Linux leaves pages that a process freed with MADV_FREE in the process until it needs the memory, and counts them as
// resident until then. So the attributed memory of a process can be more than it uses there, but never less.
// attributed_memory_in_use_bytes() leaves those pages out.
// NB: It walks every page of the process, which takes about 6 ms per GiB that is resident. Call it off the main
//     thread, and only for a process whose attributed memory matters.
#if defined(AK_OS_LINUX)
inline constexpr bool attributed_memory_counts_freed_memory = true;
CORE_API Optional<u64> attributed_memory_in_use_bytes(pid_t);
#else
inline constexpr bool attributed_memory_counts_freed_memory = false;
inline Optional<u64> attributed_memory_in_use_bytes(pid_t) { return {}; }
#endif

}
