/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>

class QWindow;
struct zwp_locked_pointer_v1;
struct zwp_pointer_constraints_v1;
struct zwp_relative_pointer_manager_v1;
struct zwp_relative_pointer_v1;

namespace Ladybird {

// Locks the pointer to a window on Wayland, where the cursor cannot be moved back to where it was, and reports how far
// the pointer moves. Qt's queue dispatches the events of the lock on the main thread.
class WaylandPointerLock {
    AK_MAKE_NONCOPYABLE(WaylandPointerLock);
    AK_MAKE_NONMOVABLE(WaylandPointerLock);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Null if the compositor cannot lock the pointer, or report its relative motion. The compositor locks the pointer
    // once it is in the window, which may be later.
    static OwnPtr<WaylandPointerLock> create(QWindow&, Function<void()> on_locked, Function<void(double dx, double dy)> on_motion, Function<void()> on_unlocked);
    ~WaylandPointerLock();

private:
    WaylandPointerLock(Function<void()> on_locked, Function<void(double dx, double dy)> on_motion, Function<void()> on_unlocked);

    zwp_pointer_constraints_v1* m_pointer_constraints { nullptr };
    zwp_relative_pointer_manager_v1* m_relative_pointer_manager { nullptr };
    zwp_locked_pointer_v1* m_locked_pointer { nullptr };
    zwp_relative_pointer_v1* m_relative_pointer { nullptr };
    Function<void()> m_on_locked;
    Function<void(double dx, double dy)> m_on_motion;
    Function<void()> m_on_unlocked;
};

}
