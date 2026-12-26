/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/Export.h>

// Writing pictures as a plane of luma and two planes of chroma at half its resolution each way, with 8 bits per sample
// (I420). This is what video encoders take.

namespace Media {

struct PlaneToFill {
    u8* samples { nullptr };
    size_t bytes_per_row { 0 };
};

struct I420PlanesToFill {
    PlaneToFill y;
    PlaneToFill u;
    PlaneToFill v;
};

// From full-range planes of green, blue and red, with a byte per pixel and rows without padding, into limited range by
// the BT.601 matrix.
MEDIACODECS_API void write_rgb_planes_as_i420(Gfx::IntSize, u8 const* green, u8 const* blue, u8 const* red, I420PlanesToFill const&);

}
