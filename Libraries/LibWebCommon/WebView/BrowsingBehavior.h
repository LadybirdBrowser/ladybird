/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace WebView {

struct BrowsingBehavior {
    bool enable_autoscroll { true };
    bool enable_primary_paste { true };
};

}

#include <LibWebCommon/WebView/BrowsingBehaviorCodecs.h>
