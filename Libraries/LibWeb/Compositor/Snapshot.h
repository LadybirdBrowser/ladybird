/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibWeb/Forward.h>

namespace Web::Compositor {

// A raster that the compositor keeps until it is released over the connection.
struct Snapshot {
    CompositorConnection& connection;
    u64 token { 0 };
};

}
