/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <LibGC/Root.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Page/ScreenWakeLockState.h>

namespace Web {

class ScreenWakeLockHandle {
    AK_MAKE_NONCOPYABLE(ScreenWakeLockHandle);
    AK_MAKE_NONMOVABLE(ScreenWakeLockHandle);

public:
    explicit ScreenWakeLockHandle(Page&);
    ~ScreenWakeLockHandle();

private:
    // NB: The document of the element that holds the lock keeps the page alive.
    GC::Ref<Page> m_page;
};

}
