/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <LibCore/Platform/MemoryPressure.h>

#include <AK/Windows.h>

namespace Core::Platform {

static constexpr u64 critical_available_memory_percent = 5;
static constexpr u64 minimum_critical_available_memory = 200 * MiB;
static constexpr u64 maximum_critical_available_memory = 1 * GiB;

MemoryPressure system_memory_pressure()
{
    MEMORYSTATUSEX status {};
    status.dwLength = sizeof(status);
    if (!GlobalMemoryStatusEx(&status) || status.ullTotalPhys == 0)
        return MemoryPressure::Normal;

    auto critical_available_memory = clamp(static_cast<u64>(status.ullTotalPhys) / 100 * critical_available_memory_percent, minimum_critical_available_memory, maximum_critical_available_memory);
    if (status.ullAvailPhys <= critical_available_memory || status.ullAvailPageFile <= critical_available_memory)
        return MemoryPressure::Critical;
    return MemoryPressure::Normal;
}

}
