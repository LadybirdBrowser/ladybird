/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Math.h>
#include <AK/Optional.h>
#include <LibGfx/Size.h>

namespace Gfx {

// The size of a frame decoded at 1/denominator of an image's size, rounded up as libjpeg rounds it.
inline IntSize reduced_size(IntSize size, u8 denominator)
{
    return { ceil_div(size.width(), static_cast<int>(denominator)), ceil_div(size.height(), static_cast<int>(denominator)) };
}

// The denominator of the reduction that decodes an image of the size to a frame of frame_size, if one does.
inline Optional<u8> reduction_denominator_giving(IntSize frame_size, IntSize size)
{
    for (u8 denominator : { 1, 2, 4, 8 }) {
        if (reduced_size(size, denominator) == frame_size)
            return denominator;
    }
    return {};
}

// Of the reductions an image can be decoded at, 1/8, 1/4 and 1/2, the denominator of the smallest whose frame still
// covers ideal_size, or 1 if none does.
inline u8 reduction_denominator_covering(IntSize size, Optional<IntSize> ideal_size)
{
    if (!ideal_size.has_value() || ideal_size->is_empty())
        return 1;
    for (int denominator : { 8, 4, 2 }) {
        auto reduced = reduced_size(size, denominator);
        if (reduced.width() >= ideal_size->width() && reduced.height() >= ideal_size->height())
            return static_cast<u8>(denominator);
    }
    return 1;
}

}
