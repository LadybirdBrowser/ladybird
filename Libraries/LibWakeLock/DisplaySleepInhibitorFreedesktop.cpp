/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/DisplaySleepInhibitor.h>
#include <LibWakeLock/FreedesktopInhibitor.h>

namespace WakeLock {

// Sandboxes without access to the screen saver's name reach it through the portal instead.
static constexpr Freedesktop::InhibitService display_inhibit_services[] = {
    { "org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver", Freedesktop::InhibitCall::ApplicationNameAndReason },
    Freedesktop::portal_service(Freedesktop::portal_inhibit_idle_flag),
};

namespace Detail {

struct DisplaySleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;

    explicit DisplaySleepInhibitorImpl(NonnullRefPtr<Freedesktop::Inhibition> inhibition)
        : inhibition(move(inhibition))
    {
    }

    ~DisplaySleepInhibitorImpl()
    {
        inhibition->release();
    }

    NonnullRefPtr<Freedesktop::Inhibition> inhibition;
};

}

DisplaySleepInhibitor DisplaySleepInhibitor::create(StringView reason)
{
    return DisplaySleepInhibitor { make<Detail::DisplaySleepInhibitorImpl>(Freedesktop::Inhibition::acquire(display_inhibit_services, reason)) };
}

DisplaySleepInhibitor::DisplaySleepInhibitor(NonnullOwnPtr<Detail::DisplaySleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

DisplaySleepInhibitor::DisplaySleepInhibitor(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor& DisplaySleepInhibitor::operator=(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor::~DisplaySleepInhibitor() = default;

}
