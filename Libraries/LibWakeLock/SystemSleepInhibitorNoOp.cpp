/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/SystemSleepInhibitor.h>

#include <AK/StdLibExtras.h>

namespace WakeLock {

namespace Detail {

struct SystemSleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;
};

}

SystemSleepInhibitor SystemSleepInhibitor::create(StringView)
{
    return SystemSleepInhibitor { make<Detail::SystemSleepInhibitorImpl>() };
}

SystemSleepInhibitor::SystemSleepInhibitor(NonnullOwnPtr<Detail::SystemSleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

SystemSleepInhibitor::SystemSleepInhibitor(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor& SystemSleepInhibitor::operator=(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor::~SystemSleepInhibitor() = default;

}
