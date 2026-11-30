/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/StringView.h>

namespace WakeLock {

namespace Detail {

struct SystemSleepInhibitorImpl;

}

class SystemSleepInhibitor {
public:
    // Failing to inhibit sleep is logged rather than reported, since nothing could be done about it.
    static SystemSleepInhibitor create(StringView reason);

    SystemSleepInhibitor(SystemSleepInhibitor const&) = delete;
    SystemSleepInhibitor& operator=(SystemSleepInhibitor const&) = delete;

    SystemSleepInhibitor(SystemSleepInhibitor&&);
    SystemSleepInhibitor& operator=(SystemSleepInhibitor&&);

    ~SystemSleepInhibitor();

private:
    explicit SystemSleepInhibitor(NonnullOwnPtr<Detail::SystemSleepInhibitorImpl>);

    OwnPtr<Detail::SystemSleepInhibitorImpl> m_impl;
};

}
