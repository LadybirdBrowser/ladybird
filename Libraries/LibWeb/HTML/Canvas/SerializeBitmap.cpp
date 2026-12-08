/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/MemoryStream.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/ImageFormats/JPEGWriter.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibWeb/HTML/Canvas/SerializeBitmap.h>

namespace Web::HTML {

static bool type_is_jpeg(Utf16View type)
{
    return type.equals_ignoring_ascii_case(u"image/jpeg"sv);
}

bool serialization_of_the_bitmap_supports_coding_independent_code_points(Utf16View type)
{
    // NB: The color space of a canvas is described by coding-independent code points, which PNG can carry and JPEG
    //     cannot. Every type that is not JPEG is serialized as PNG.
    return !type_is_jpeg(type);
}

bool serialization_of_the_bitmap_supports_color_space(Utf16View type, Gfx::ColorSpace const& color_space)
{
    // NB: Every type that is serialized can carry an ICC profile.
    return !color_space.data().has<Gfx::ColorSpace::CICP>() || serialization_of_the_bitmap_supports_coding_independent_code_points(type);
}

extern "C" {

// What Bindings/Rust/src/html/offscreen_canvas.rs asks of LibWeb.
bool web_canvas_encode_bitmap(Gfx::DecodedImageFrame const* frame, bool as_jpeg, bool has_jpeg_quality, i32 jpeg_quality, void* receiver, void (*receive)(void*, u8 const*, size_t));
}

static ErrorOr<ByteBuffer> encode_bitmap(Gfx::DecodedImageFrame const& frame, bool as_jpeg, Optional<i32> jpeg_quality)
{
    auto bitmap = frame.bitmap_sharing_pixels();
    Optional<ReadonlyBytes> icc_data;
    Optional<Media::CodingIndependentCodePoints> cicp;
    frame.color_space().data().visit(
        [](Empty) { },
        [&](Gfx::ColorSpace::CICP const& color_space_cicp) {
            cicp = Media::CodingIndependentCodePoints { color_space_cicp.color_primaries, color_space_cicp.transfer_characteristics, Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full };
        },
        [&](NonnullRefPtr<Gfx::ColorSpace::ICCProfile const> const& icc_profile) {
            icc_data = icc_profile->bytes();
        });

    if (as_jpeg) {
        VERIFY(!cicp.has_value());
        AllocatingMemoryStream file;
        Gfx::JPEGWriter::Options jpeg_options;
        jpeg_options.icc_data = icc_data;
        if (jpeg_quality.has_value())
            jpeg_options.quality = *jpeg_quality;
        TRY(Gfx::JPEGWriter::encode(file, *bitmap, jpeg_options));
        return file.read_until_eof();
    }
    return Gfx::PNGWriter::encode(*bitmap, { .icc_data = icc_data, .cicp = cicp });
}

// The bitmap of the frame encoded as a JPEG file, with the quality if it has one, or as a PNG file, which includes the
// color profile of the frame, whose bytes are lent to the receiver for one call of receive. A frame encoded as JPEG
// must not be described by coding-independent code points.
bool web_canvas_encode_bitmap(Gfx::DecodedImageFrame const* frame, bool as_jpeg, bool has_jpeg_quality, i32 jpeg_quality, void* receiver, void (*receive)(void*, u8 const*, size_t))
{
    auto file = encode_bitmap(*frame, as_jpeg, has_jpeg_quality ? Optional<i32> { jpeg_quality } : Optional<i32> {});
    if (file.is_error())
        return false;
    receive(receiver, file.value().data(), file.value().size());
    return true;
}

}
