/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Span.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>

// Writing pictures as a plane of luma and two planes of chroma at half its resolution each way, with 8 bits per sample
// and rows without padding (I420). This is what video encoders take, and what cameras give or come close to giving.

namespace Media {

// What the conversions below make of pixels in sRGB.
inline constexpr CodingIndependentCodePoints SRGB_AS_BT601_LIMITED_RANGE {
    ColorPrimaries::BT709,
    TransferCharacteristics::IEC61966,
    MatrixCoefficients::BT601,
    VideoFullRangeFlag::Studio,
};

MEDIACODECS_API VideoFrameMetadata i420_frame_metadata(Gfx::IntSize, CodingIndependentCodePoints const&);

// From rows of pixels that are each a byte of blue, green, red and alpha, into planes of the same size. The alpha is
// taken to have been multiplied into the colors already, which leaves the picture as it looks on black.
MEDIACODECS_API ErrorOr<void> write_bgra_as_i420(ReadonlyBytes pixels, size_t bytes_per_row, Gfx::YUVData& destination);
// The same, with the red first and the blue third.
MEDIACODECS_API ErrorOr<void> write_rgba_as_i420(ReadonlyBytes pixels, size_t bytes_per_row, Gfx::YUVData& destination);

// Black in limited range.
MEDIACODECS_API ErrorOr<void> fill_i420_with_black(Gfx::YUVData& destination);

}
