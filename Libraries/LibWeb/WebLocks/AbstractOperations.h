/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWebCommon/Forward.h>

namespace Web::WebLocks {

// Tells the agent of this thread what became of its operation, or of its lock.
WEB_API void deliver_lock_notice(LockNotice);

}
