/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/FixedArray.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Subsampling.h>

namespace Media::Codecs {

// Uncompressed planar YUV video. Each frame's data holds its planes laid out as a frame's buffer holds them (see
// frame_plane_layout()), and the codec configuration describes them. A frame without data is black.
struct MEDIACODECS_API RawYUVFormat {
    Gfx::IntSize size;
    u8 bit_depth { 8 };
    Subsampling subsampling { Subsampling::yuv420() };
    CodingIndependentCodePoints cicp;

    FixedArray<u8> to_configuration() const;
    static ErrorOr<RawYUVFormat> from_configuration(ReadonlyBytes);
    // Fills planes laid out for this format with black.
    void fill_with_black(Bytes frame_data) const;

    bool operator==(RawYUVFormat const&) const = default;
};

}
