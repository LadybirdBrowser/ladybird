/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/BuiltinWrappers.h>
#include <AK/Math.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibImageDecoders/RustFFI.h>

namespace Gfx {

// The average of the pixels in a cell of the frame, of which each row begins at the column.
static u32 average_of_cell(ReadonlySpan<u32 const*> rows, int column, int column_count)
{
    Array<u32, 4> sums {};
    for (auto const* row : rows) {
        for (auto pixel : ReadonlySpan<u32> { row + column, static_cast<size_t>(column_count) }) {
            for (int channel = 0; channel < 4; ++channel)
                sums[channel] += (pixel >> (channel * 8)) & 0xff;
        }
    }
    u32 pixel_count = rows.size() * column_count;
    u32 average = 0;
    for (int channel = 0; channel < 4; ++channel)
        average |= (sums[channel] + pixel_count / 2) / pixel_count << (channel * 8);
    return average;
}

// OPTIMIZATION: Only the cells at the far edges can be partial. The size of the others is known to the compiler, and two of
//               the four channels are summed in the halves of a word at a time, which hold the sum of 64 pixels.
template<int denominator>
static void write_averages_of_whole_cells(ReadonlySpan<u32 const*> rows, Span<u32> output)
{
    static constexpr u32 mask_of_two_channels = 0x00ff00ff;
    static constexpr u32 pixel_count = denominator * denominator;
    static constexpr u32 half_in_each = pixel_count / 2 * 0x00010001;
    static constexpr int shift = count_trailing_zeroes(pixel_count);
    for (size_t x = 0; x < output.size(); ++x) {
        u32 even_channels = half_in_each;
        u32 odd_channels = half_in_each;
        for (int row = 0; row < denominator; ++row) {
            for (int column = 0; column < denominator; ++column) {
                auto pixel = rows[row][x * denominator + column];
                even_channels += pixel & mask_of_two_channels;
                odd_channels += (pixel >> 8) & mask_of_two_channels;
            }
        }
        output[x] = ((even_channels >> shift) & mask_of_two_channels) | ((odd_channels >> shift) & mask_of_two_channels) << 8;
    }
}

ErrorOr<NonnullRefPtr<Bitmap>> reduced_bitmap(NonnullRefPtr<Bitmap> bitmap, u8 denominator)
{
    if (denominator == 1 || Bitmap::minimum_pitch(1, bitmap->format()) != sizeof(u32))
        return bitmap;

    auto size = reduced_size(bitmap->size(), denominator);
    auto reduced = TRY(Bitmap::create_shareable_with_gpu_access(bitmap->format(), bitmap->alpha_type(), size));
    for (int y = 0; y < size.height(); ++y) {
        Vector<u32 const*, 8> rows;
        for (int row = y * denominator; row < min((y + 1) * denominator, bitmap->height()); ++row)
            rows.unchecked_append(reinterpret_cast<u32 const*>(bitmap->scanline_u8(row)));
        Span<u32> output { reinterpret_cast<u32*>(reduced->scanline_u8(y)), static_cast<size_t>(size.width()) };

        size_t whole_cell_count = rows.size() == denominator ? bitmap->width() / denominator : 0;
        auto whole_cells = output.trim(whole_cell_count);
        if (denominator == 2)
            write_averages_of_whole_cells<2>(rows, whole_cells);
        else if (denominator == 4)
            write_averages_of_whole_cells<4>(rows, whole_cells);
        else if (denominator == 8)
            write_averages_of_whole_cells<8>(rows, whole_cells);
        else
            VERIFY_NOT_REACHED();
        for (int x = whole_cell_count; x < size.width(); ++x) {
            auto column = x * denominator;
            output[x] = average_of_cell(rows, column, min<int>(denominator, bitmap->width() - column));
        }
    }
    return reduced;
}

static ColorSpace color_space_of(ImageDecoders::FFI::ImageDescription const& description)
{
    if (description.has_cicp) {
        // NB: The decoders only name color spaces that this takes.
        return MUST(ColorSpace::from_cicp({ Media::color_primaries_from_code_point(description.color_primaries), Media::transfer_characteristics_from_code_point(description.transfer_characteristics), Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full }, description.maximum_content_light_level));
    }
    return MUST(ColorSpace::from_icc_bytes(description.icc_profile));
}

static Optional<ImageDecoders::FFI::IntSize> to_ffi(Optional<IntSize> size)
{
    return size.map([](auto size) { return ImageDecoders::FFI::IntSize { size.width(), size.height() }; });
}

ErrorOr<NonnullRefPtr<ImageDecoder>> ImageDecoder::create(ReadonlyBytes data)
{
    ImageDecoders::FFI::ImageDescription description {};
    auto* image = ImageDecoders::FFI::image_rust_open(data, &description);
    if (!image)
        return Error::from_string_literal("Could not open an image");
    return adopt_ref(*new ImageDecoder(*image, description));
}

ImageDecoder::ImageDecoder(ImageDecoders::FFI::OpenImage& image, ImageDecoders::FFI::ImageDescription const& description)
    : m_image(image)
    , m_size(description.size.width, description.size.height)
    , m_frame_count(description.frame_count)
    , m_loop_count(description.loop_count)
    , m_can_decode_at_reduced_sizes(description.can_decode_at_reduced_sizes)
    , m_header_tells_still_image(description.header_tells_still_image)
    , m_color_space(color_space_of(description))
{
}

ImageDecoder::~ImageDecoder()
{
    ImageDecoders::FFI::image_rust_close(&m_image);
}

int ImageDecoder::frame_duration(size_t index) const
{
    return AK::clamp_to<int>(ImageDecoders::FFI::image_rust_frame_duration(&m_image, index));
}

ErrorOr<ImageFrameDescriptor> ImageDecoder::frame(size_t index, Optional<IntSize> ideal_size) const
{
    auto size = to_ffi(ideal_size);
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_frame(&m_image, index, size.has_value() ? &*size : nullptr));
    if (!bitmap)
        return Error::from_string_literal("Could not decode a frame of an image");
    return ImageFrameDescriptor { adopt_ref(*bitmap), frame_duration(index) };
}

Optional<GainMap> ImageDecoder::gain_map(Optional<IntSize> ideal_size) const
{
    auto size = to_ffi(ideal_size);
    ImageDecoders::FFI::GainMapMetadata metadata {};
    auto* bitmap = static_cast<Bitmap*>(ImageDecoders::FFI::image_rust_gain_map(&m_image, size.has_value() ? &*size : nullptr, &metadata));
    if (!bitmap)
        return {};
    return GainMap { adopt_ref(*bitmap), bit_cast<GainMapMetadata>(metadata) };
}

}
