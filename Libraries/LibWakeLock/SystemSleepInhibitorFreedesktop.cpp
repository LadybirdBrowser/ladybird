/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/FreedesktopInhibitor.h>
#include <LibWakeLock/SystemSleepInhibitor.h>

namespace WakeLock {

// KDE takes this through PowerManagement, GNOME through its session manager, and sandboxes through the portal.
static constexpr Freedesktop::InhibitService system_inhibit_services[] = {
    { "org.freedesktop.PowerManagement", "/org/freedesktop/PowerManagement/Inhibit", "org.freedesktop.PowerManagement.Inhibit", Freedesktop::InhibitCall::ApplicationNameAndReason },
    { "org.gnome.SessionManager", "/org/gnome/SessionManager", "org.gnome.SessionManager", Freedesktop::InhibitCall::GnomeSessionManager, Freedesktop::gnome_session_manager_inhibit_suspend_flag },
    Freedesktop::portal_service(Freedesktop::portal_inhibit_suspend_flag),
};

namespace Detail {

struct SystemSleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;

    explicit SystemSleepInhibitorImpl(NonnullRefPtr<Freedesktop::Inhibition> inhibition)
        : inhibition(move(inhibition))
    {
    }

    ~SystemSleepInhibitorImpl()
    {
        inhibition->release();
    }

    NonnullRefPtr<Freedesktop::Inhibition> inhibition;
};

}

SystemSleepInhibitor SystemSleepInhibitor::create(StringView reason)
{
    return SystemSleepInhibitor { make<Detail::SystemSleepInhibitorImpl>(Freedesktop::Inhibition::acquire(system_inhibit_services, reason)) };
}

SystemSleepInhibitor::SystemSleepInhibitor(NonnullOwnPtr<Detail::SystemSleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

SystemSleepInhibitor::SystemSleepInhibitor(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor& SystemSleepInhibitor::operator=(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor::~SystemSleepInhibitor() = default;

}
