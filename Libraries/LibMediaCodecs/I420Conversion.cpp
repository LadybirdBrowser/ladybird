/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/I420Conversion.h>

namespace Media {

// ITU-R BT.601 for 8-bit samples in limited range, in 8.8 fixed point.
static u8 luma_from_rgb(u32 red, u32 green, u32 blue)
{
    return static_cast<u8>(((66 * red + 129 * green + 25 * blue + 128) >> 8) + 16);
}

static u8 blue_chroma_from_rgb(i32 red, i32 green, i32 blue)
{
    return static_cast<u8>(((-38 * red - 74 * green + 112 * blue + 128) >> 8) + 128);
}

static u8 red_chroma_from_rgb(i32 red, i32 green, i32 blue)
{
    return static_cast<u8>(((112 * red - 94 * green - 18 * blue + 128) >> 8) + 128);
}

void write_rgb_planes_as_i420(Gfx::IntSize size, u8 const* green, u8 const* blue, u8 const* red, I420PlanesToFill const& destination)
{
    auto width = static_cast<size_t>(size.width());
    auto height = static_cast<size_t>(size.height());
    for (size_t row = 0; row < height; ++row) {
        auto* y = destination.y.samples + row * destination.y.bytes_per_row;
        for (size_t column = 0; column < width; ++column) {
            auto pixel = row * width + column;
            y[column] = luma_from_rgb(red[pixel], green[pixel], blue[pixel]);
        }
    }
    // Each chroma sample covers a block of up to two pixels each way, and takes their average.
    for (size_t row = 0; row < height; row += 2) {
        auto* u = destination.u.samples + row / 2 * destination.u.bytes_per_row;
        auto* v = destination.v.samples + row / 2 * destination.v.bytes_per_row;
        auto upper = row * width;
        auto lower = row + 1 < height ? upper + width : upper;
        for (size_t column = 0; column < width; column += 2) {
            auto right = column + 1 < width ? column + 1 : column;
            auto average_of = [&](u8 const* plane) {
                return (plane[upper + column] + plane[upper + right] + plane[lower + column] + plane[lower + right] + 2) / 4;
            };
            auto average_red = average_of(red);
            auto average_green = average_of(green);
            auto average_blue = average_of(blue);
            u[column / 2] = blue_chroma_from_rgb(average_red, average_green, average_blue);
            v[column / 2] = red_chroma_from_rgb(average_red, average_green, average_blue);
        }
    }
}

}
