/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/GainMap.h>
#include <private/SkGainmapInfo.h>

namespace Gfx {

SkGainmapInfo to_skia_gain_map_info(GainMapMetadata const&);

}
