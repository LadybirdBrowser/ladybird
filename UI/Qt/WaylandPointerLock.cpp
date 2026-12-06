/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/WaylandPointerLock.h>

#ifdef LADYBIRD_HAS_WAYLAND_ACTIVATION
#    include <UI/Qt/WaylandRegistry.h>
#    include <UI/Qt/WaylandWindow.h>

#    include <QGuiApplication>
#    include <QWindow>

// NB: The generated listener functions cast the const away from the listeners they pass to libwayland.
#    pragma GCC diagnostic push
#    pragma GCC diagnostic ignored "-Wcast-qual"
#    include <pointer-constraints-unstable-v1-client-protocol.h>
#    include <relative-pointer-unstable-v1-client-protocol.h>
#    pragma GCC diagnostic pop
#    include <wayland-client.h>
#endif

namespace Ladybird {

#ifndef LADYBIRD_HAS_WAYLAND_ACTIVATION

OwnPtr<WaylandPointerLock> WaylandPointerLock::create(QWindow&, Function<void()>, Function<void(double dx, double dy)>, Function<void()>)
{
    return nullptr;
}

WaylandPointerLock::~WaylandPointerLock() = default;

#else

OwnPtr<WaylandPointerLock> WaylandPointerLock::create(QWindow& window, Function<void()> on_locked, Function<void(double dx, double dy)> on_motion, Function<void()> on_unlocked)
{
    auto* application = wayland_application();
    auto* surface = wayland_surface_for_window(window);
    auto* pointer = application ? application->pointer() : nullptr;
    if (!surface || !pointer)
        return nullptr;
    auto registry = WaylandRegistry::create();
    if (!registry)
        return nullptr;

    auto lock = adopt_own(*new WaylandPointerLock(move(on_locked), move(on_motion), move(on_unlocked)));
    lock->m_pointer_constraints = registry->bind<zwp_pointer_constraints_v1>(zwp_pointer_constraints_v1_interface, 1);
    lock->m_relative_pointer_manager = registry->bind<zwp_relative_pointer_manager_v1>(zwp_relative_pointer_manager_v1_interface, 1);
    if (!lock->m_pointer_constraints || !lock->m_relative_pointer_manager)
        return nullptr;

    // NB: The lock ends for good when the compositor ends it, as when the window loses focus.
    lock->m_locked_pointer = zwp_pointer_constraints_v1_lock_pointer(lock->m_pointer_constraints, surface, pointer, nullptr, ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_ONESHOT);
    lock->m_relative_pointer = zwp_relative_pointer_manager_v1_get_relative_pointer(lock->m_relative_pointer_manager, pointer);
    if (!lock->m_locked_pointer || !lock->m_relative_pointer)
        return nullptr;

    static zwp_locked_pointer_v1_listener const locked_pointer_listener {
        .locked = [](void* data, zwp_locked_pointer_v1*) {
            auto& lock = *static_cast<WaylandPointerLock*>(data);
            lock.m_on_locked(); },
        .unlocked = [](void* data, zwp_locked_pointer_v1*) {
            auto& lock = *static_cast<WaylandPointerLock*>(data);
            if (lock.m_on_unlocked)
                lock.m_on_unlocked(); },
    };
    zwp_locked_pointer_v1_add_listener(lock->m_locked_pointer, &locked_pointer_listener, lock.ptr());

    static zwp_relative_pointer_v1_listener const relative_pointer_listener {
        .relative_motion = [](void* data, zwp_relative_pointer_v1*, uint32_t, uint32_t, wl_fixed_t dx, wl_fixed_t dy, wl_fixed_t, wl_fixed_t) {
            auto& lock = *static_cast<WaylandPointerLock*>(data);
            lock.m_on_motion(wl_fixed_to_double(dx), wl_fixed_to_double(dy));
        },
    };
    zwp_relative_pointer_v1_add_listener(lock->m_relative_pointer, &relative_pointer_listener, lock.ptr());

    // NB: The objects outlive the registry, so Qt dispatches their events.
    WaylandRegistry::move_to_qt_queue(lock->m_pointer_constraints);
    WaylandRegistry::move_to_qt_queue(lock->m_relative_pointer_manager);
    WaylandRegistry::move_to_qt_queue(lock->m_locked_pointer);
    WaylandRegistry::move_to_qt_queue(lock->m_relative_pointer);
    return lock;
}

WaylandPointerLock::WaylandPointerLock(Function<void()> on_locked, Function<void(double dx, double dy)> on_motion, Function<void()> on_unlocked)
    : m_on_locked(move(on_locked))
    , m_on_motion(move(on_motion))
    , m_on_unlocked(move(on_unlocked))
{
}

WaylandPointerLock::~WaylandPointerLock()
{
    if (m_relative_pointer)
        zwp_relative_pointer_v1_destroy(m_relative_pointer);
    if (m_locked_pointer)
        zwp_locked_pointer_v1_destroy(m_locked_pointer);
    if (m_relative_pointer_manager)
        zwp_relative_pointer_manager_v1_destroy(m_relative_pointer_manager);
    if (m_pointer_constraints)
        zwp_pointer_constraints_v1_destroy(m_pointer_constraints);
}

#endif

}
