/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace Web {

enum class NavigatorCompatibilityMode : u8 {
    Chrome,
    Gecko,
    WebKit
};

}
