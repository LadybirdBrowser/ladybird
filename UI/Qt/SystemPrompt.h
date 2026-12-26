/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/kmalloc.h>

namespace Ladybird {

// Stands for a prompt of the operating system, such as its question if the browser may use the camera. The system shows
// it over every window, so for as long as one exists, no page is in fullscreen, where it could pass for another site.
class SystemPrompt {
    AK_MAKE_NONCOPYABLE(SystemPrompt);
    AK_MAKE_NONMOVABLE(SystemPrompt);

public:
    AK_ALLOC_WITH_KMALLOC;

    SystemPrompt();
    ~SystemPrompt();

    static bool is_any_open();
};

}
