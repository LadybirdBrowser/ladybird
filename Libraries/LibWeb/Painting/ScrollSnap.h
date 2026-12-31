/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/NodeArena.h>

namespace Web::Painting {

enum class RegisterScrollSnapContainer : u8 {
    No,
    Yes,
};

// Whether the box is a scroll snap container, which the render state registers for the next re-snap where asked to.
WEB_API bool is_scroll_snap_container(Layout::Node const&, RegisterScrollSnapContainer = RegisterScrollSnapContainer::No);

}
