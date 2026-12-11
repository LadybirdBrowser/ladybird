/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/MemoryStream.h>
#include <LibMediaCodecs/Codecs/RawYUV.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>

namespace Media::Codecs {

static constexpr size_t CONFIGURATION_SIZE = 15;

FixedArray<u8> RawYUVFormat::to_configuration() const
{
    auto configuration = MUST(FixedArray<u8>::create(CONFIGURATION_SIZE));
    FixedMemoryStream stream { configuration.span() };
    MUST(stream.write_value<LittleEndian<u32>>(size.width()));
    MUST(stream.write_value<LittleEndian<u32>>(size.height()));
    MUST(stream.write_value(bit_depth));
    MUST(stream.write_value<u8>(subsampling.x()));
    MUST(stream.write_value<u8>(subsampling.y()));
    MUST(stream.write_value(to_underlying(cicp.color_primaries())));
    MUST(stream.write_value(to_underlying(cicp.transfer_characteristics())));
    MUST(stream.write_value(to_underlying(cicp.matrix_coefficients())));
    MUST(stream.write_value(to_underlying(cicp.video_full_range_flag())));
    return configuration;
}

ErrorOr<RawYUVFormat> RawYUVFormat::from_configuration(ReadonlyBytes configuration)
{
    if (configuration.size() != CONFIGURATION_SIZE)
        return Error::from_string_literal("Raw YUV configuration is the wrong size");
    FixedMemoryStream stream { configuration };
    u32 width = TRY(stream.read_value<LittleEndian<u32>>());
    u32 height = TRY(stream.read_value<LittleEndian<u32>>());
    auto bit_depth = TRY(stream.read_value<u8>());
    auto subsampled_x = TRY(stream.read_value<u8>());
    auto subsampled_y = TRY(stream.read_value<u8>());
    auto color_primaries = TRY(stream.read_value<u8>());
    auto transfer_characteristics = TRY(stream.read_value<u8>());
    auto matrix_coefficients = TRY(stream.read_value<u8>());
    auto video_full_range_flag = TRY(stream.read_value<u8>());
    if (width == 0 || height == 0 || width > NumericLimits<i32>::max() || height > NumericLimits<i32>::max())
        return Error::from_string_literal("Raw YUV configuration has an invalid size");
    if (bit_depth < 8 || bit_depth > 16 || subsampled_x > 1 || subsampled_y > 1)
        return Error::from_string_literal("Raw YUV configuration has an invalid layout");
    RawYUVFormat format {
        .size = { static_cast<int>(width), static_cast<int>(height) },
        .bit_depth = bit_depth,
        .subsampling = { subsampled_x != 0, subsampled_y != 0 },
        .cicp = {
            color_primaries_from_code_point(color_primaries),
            transfer_characteristics_from_code_point(transfer_characteristics),
            matrix_coefficients_from_code_point(matrix_coefficients),
            video_full_range_flag_from_code_point(video_full_range_flag),
        },
    };
    TRY(frame_plane_layout(format.size, format.bit_depth, format.subsampling));
    return format;
}

void RawYUVFormat::fill_with_black(Bytes frame_data) const
{
    auto layout = MUST(frame_plane_layout(size, bit_depth, subsampling));
    VERIFY(frame_data.size() >= layout.total_byte_count);
    // Black is the lowest luma, which limited range puts at 16 in 8 bits, and chroma that adds no colour.
    auto is_full_range = cicp.video_full_range_flag() == VideoFullRangeFlag::Full;
    u32 black_luma = is_full_range ? 0 : 16u << (bit_depth - 8);
    // With the identity matrix, the planes hold green, blue and red, which are all at their lowest in black.
    u32 neutral_chroma = 1u << (bit_depth - 1);
    if (cicp.matrix_coefficients() == MatrixCoefficients::Identity)
        neutral_chroma = black_luma;
    auto fill = [&](size_t offset, size_t byte_count, u32 value) {
        auto plane = frame_data.slice(offset, byte_count);
        if (bit_depth <= 8)
            plane.fill(static_cast<u8>(value));
        else
            plane.reinterpret<u16>().fill(static_cast<u16>(value));
    };
    fill(0, layout.y_size, black_luma);
    fill(layout.u_offset, layout.u_size, neutral_chroma);
    fill(layout.v_offset, layout.v_size, neutral_chroma);
}

}
