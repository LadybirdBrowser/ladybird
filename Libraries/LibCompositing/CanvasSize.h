/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibGfx/Size.h>

namespace Compositing {

inline constexpr i64 max_canvas_area = 16384 * 16384;

// The GPU holds a 2D canvas in one texture. Most GPUs take textures with sides of up to 16384 pixels.
inline constexpr int max_canvas_2d_side = 16384;

inline constexpr bool is_valid_canvas_2d_size(Gfx::IntSize size)
{
    return !size.is_empty() && size.width() <= max_canvas_2d_side && size.height() <= max_canvas_2d_side;
}

}
