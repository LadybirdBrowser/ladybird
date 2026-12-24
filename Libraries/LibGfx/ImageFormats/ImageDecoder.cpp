/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/BuiltinWrappers.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibGfx/ImageFormats/AVIFLoader.h>
#include <LibGfx/ImageFormats/BMPLoader.h>
#include <LibGfx/ImageFormats/GIFLoader.h>
#include <LibGfx/ImageFormats/ICOLoader.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibGfx/ImageFormats/JPEGLoader.h>
#include <LibGfx/ImageFormats/JPEGXLLoader.h>
#include <LibGfx/ImageFormats/PNGLoader.h>
#include <LibGfx/ImageFormats/WebPLoader.h>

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

static ErrorOr<OwnPtr<ImageDecoderPlugin>> probe_and_sniff_for_appropriate_plugin(ReadonlyBytes bytes)
{
    struct ImagePluginInitializer {
        bool (*sniff)(ReadonlyBytes) = nullptr;
        ErrorOr<NonnullOwnPtr<ImageDecoderPlugin>> (*create)(ReadonlyBytes) = nullptr;
    };

    static constexpr ImagePluginInitializer s_initializers[] = {
        { BMPImageDecoderPlugin::sniff, BMPImageDecoderPlugin::create },
        { GIFImageDecoderPlugin::sniff, GIFImageDecoderPlugin::create },
        { ICOImageDecoderPlugin::sniff, ICOImageDecoderPlugin::create },
        { JPEGImageDecoderPlugin::sniff, JPEGImageDecoderPlugin::create },
        { JPEGXLImageDecoderPlugin::sniff, JPEGXLImageDecoderPlugin::create },
        { PNGImageDecoderPlugin::sniff, PNGImageDecoderPlugin::create },
        { WebPImageDecoderPlugin::sniff, WebPImageDecoderPlugin::create },
        { AVIFImageDecoderPlugin::sniff, AVIFImageDecoderPlugin::create }
    };

    for (auto& plugin : s_initializers) {
        auto sniff_result = plugin.sniff(bytes);
        if (!sniff_result)
            continue;
        return TRY(plugin.create(bytes));
    }
    return OwnPtr<ImageDecoderPlugin> {};
}

ErrorOr<ColorSpace> ImageDecoder::color_space()
{
    auto maybe_cicp = TRY(m_plugin->cicp());
    if (maybe_cicp.has_value()) {
        auto cicp = maybe_cicp.release_value();

        if (cicp.matrix_coefficients() != Media::MatrixCoefficients::Identity)
            return Error::from_string_literal("Unsupported matrix coefficients for CICP");

        if (cicp.video_full_range_flag() != Media::VideoFullRangeFlag::Full)
            return Error::from_string_literal("Studio range is not supported");

        return ColorSpace::from_cicp(cicp, m_plugin->maximum_content_light_level());
    }

    auto maybe_icc_data = TRY(icc_data());
    if (!maybe_icc_data.has_value())
        return ColorSpace {};
    return ColorSpace::from_icc_bytes(maybe_icc_data.value());
}

ErrorOr<RefPtr<ImageDecoder>> ImageDecoder::try_create_for_raw_bytes(ReadonlyBytes bytes, [[maybe_unused]] Optional<ByteString> mime_type)
{
    if (auto plugin = TRY(probe_and_sniff_for_appropriate_plugin(bytes)); plugin)
        return adopt_ref_if_nonnull(new (nothrow) ImageDecoder(plugin.release_nonnull()));

    return RefPtr<ImageDecoder> {};
}

ImageDecoder::ImageDecoder(NonnullOwnPtr<ImageDecoderPlugin> plugin)
    : m_plugin(move(plugin))
{
}

}
