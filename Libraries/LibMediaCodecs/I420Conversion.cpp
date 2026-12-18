/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <LibMediaCodecs/I420Conversion.h>

namespace Media {

VideoFrameMetadata i420_frame_metadata(Gfx::IntSize size, CodingIndependentCodePoints const& cicp)
{
    VideoFrameMetadata metadata;
    metadata.size = size;
    metadata.bit_depth = 8;
    metadata.subsampling = Subsampling::yuv420();
    metadata.color_metadata.cicp = cicp;
    return metadata;
}

static ErrorOr<void> require_i420(Gfx::YUVData const& destination)
{
    if (destination.bit_depth() != 8 || destination.subsampling() != Subsampling::yuv420())
        return Error::from_string_literal("Picture is not 8-bit 4:2:0");
    return {};
}

ErrorOr<void> fill_i420_with_black(Gfx::YUVData& destination)
{
    static constexpr u8 BLACK_LUMA = 16;
    static constexpr u8 NEUTRAL_CHROMA = 128;
    TRY(require_i420(destination));
    destination.y_data().fill(BLACK_LUMA);
    destination.u_data().fill(NEUTRAL_CHROMA);
    destination.v_data().fill(NEUTRAL_CHROMA);
    return {};
}

// The last row does not need trailing padding.
static bool rows_fit(ReadonlyBytes pixels, u32 height, size_t bytes_per_row, size_t bytes_of_a_row)
{
    if (bytes_per_row < bytes_of_a_row)
        return false;
    Checked<size_t> needed = bytes_per_row;
    needed *= height - 1;
    needed += bytes_of_a_row;
    return !needed.has_overflow() && pixels.size() >= needed.value();
}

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

static ErrorOr<void> write_colors_as_i420(ReadonlyBytes pixels, size_t bytes_per_row, size_t red_offset, size_t blue_offset, Gfx::YUVData& destination)
{
    static constexpr size_t GREEN_OFFSET = 1;
    TRY(require_i420(destination));
    auto width = static_cast<u32>(destination.size().width());
    auto height = static_cast<u32>(destination.size().height());
    if (!rows_fit(pixels, height, bytes_per_row, static_cast<size_t>(width) * 4))
        return Error::from_string_literal("Picture has fewer pixels than its size says");

    auto* y = destination.y_data().data();
    auto* u = destination.u_data().data();
    auto* v = destination.v_data().data();
    for (u32 row = 0; row < height; ++row) {
        auto const* source = pixels.data() + row * bytes_per_row;
        for (u32 column = 0; column < width; ++column) {
            auto const* pixel = source + column * 4;
            *y++ = luma_from_rgb(pixel[red_offset], pixel[GREEN_OFFSET], pixel[blue_offset]);
        }
    }
    // Each chroma sample covers a block of up to two pixels each way, and takes their average.
    for (u32 row = 0; row < height; row += 2) {
        auto const* upper = pixels.data() + row * bytes_per_row;
        auto const* lower = row + 1 < height ? upper + bytes_per_row : upper;
        for (u32 column = 0; column < width; column += 2) {
            auto right = column + 1 < width ? column + 1 : column;
            i32 red = 0;
            i32 green = 0;
            i32 blue = 0;
            for (auto const* pixel : { upper + column * 4, upper + right * 4, lower + column * 4, lower + right * 4 }) {
                red += pixel[red_offset];
                green += pixel[GREEN_OFFSET];
                blue += pixel[blue_offset];
            }
            red = (red + 2) / 4;
            green = (green + 2) / 4;
            blue = (blue + 2) / 4;
            *u++ = blue_chroma_from_rgb(red, green, blue);
            *v++ = red_chroma_from_rgb(red, green, blue);
        }
    }
    return {};
}

ErrorOr<void> write_bgra_as_i420(ReadonlyBytes pixels, size_t bytes_per_row, Gfx::YUVData& destination)
{
    return write_colors_as_i420(pixels, bytes_per_row, 2, 0, destination);
}

ErrorOr<void> write_rgba_as_i420(ReadonlyBytes pixels, size_t bytes_per_row, Gfx::YUVData& destination)
{
    return write_colors_as_i420(pixels, bytes_per_row, 0, 2, destination);
}

}
