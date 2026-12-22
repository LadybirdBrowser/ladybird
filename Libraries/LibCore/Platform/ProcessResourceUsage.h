/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Platform.h>
#include <LibCore/Platform/ProcessStatistics.h>

namespace Core::Platform {

struct ProcessResourceUsage {
    u64 cpu_time_microseconds { 0 };
    u64 attributed_memory_bytes { 0 };
};

CORE_API Optional<ProcessResourceUsage> process_resource_usage(ProcessInfo const&);

// Whether the attributed memory of a process can be more than this. A caller that only looks for processes that use much
// memory asks this first, as finding the exact amount on Linux takes longer the more memory a process has.
#if defined(AK_OS_LINUX)
CORE_API bool process_may_use_more_memory_than(ProcessInfo const&, u64 bytes);
#else
inline bool process_may_use_more_memory_than(ProcessInfo const&, u64) { return true; }
#endif

}
