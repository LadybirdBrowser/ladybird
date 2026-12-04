/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/GainMap.h>

namespace Gfx {

struct JPEGGainMap {
    ReadonlyBytes jpeg;
    GainMapMetadata metadata;

    static Optional<JPEGGainMap> find(ReadonlyBytes);
};

}
