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

namespace Web::HTML {

extern "C" {

// What Bindings/Rust/src/html/offscreen_canvas.rs asks of LibWeb.
bool web_canvas_encode_bitmap(Gfx::DecodedImageFrame const* frame, bool as_jpeg, bool has_jpeg_quality, i32 jpeg_quality, void* receiver, void (*receive)(void*, u8 const*, size_t));

// What Bindings/Rust/src/html/html_canvas_element.rs asks of LibWeb.
Gfx::DecodedImageFrame* web_canvas_frame_reinterpreted_in_srgb(Gfx::DecodedImageFrame const*);

// What Bindings/Rust/src/html/canvas_bitmap.rs asks of LibWeb.
Gfx::DecodedImageFrame* web_canvas_transparent_frame(i32 width, i32 height);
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
        // FIXME: Convert a bitmap that is described by coding-independent code points, which JPEG cannot carry, to sRGB.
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
// color profile of the frame, whose bytes are lent to the receiver for one call of receive.
bool web_canvas_encode_bitmap(Gfx::DecodedImageFrame const* frame, bool as_jpeg, bool has_jpeg_quality, i32 jpeg_quality, void* receiver, void (*receive)(void*, u8 const*, size_t))
{
    auto file = encode_bitmap(*frame, as_jpeg, has_jpeg_quality ? Optional<i32> { jpeg_quality } : Optional<i32> {});
    if (file.is_error())
        return false;
    receive(receiver, file.value().data(), file.value().size());
    return true;
}

Gfx::DecodedImageFrame* web_canvas_frame_reinterpreted_in_srgb(Gfx::DecodedImageFrame const* frame)
{
    return new Gfx::DecodedImageFrame { frame->with_pixels_reinterpreted_in({}) };
}

// A frame of transparent black pixels of the size, in sRGB, allocated with new for the caller to take over, or null if
// a bitmap cannot have the size.
Gfx::DecodedImageFrame* web_canvas_transparent_frame(i32 width, i32 height)
{
    // NB: The pixels of a new shareable bitmap are zero, which is transparent black, so nothing writes them.
    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { width, height });
    if (bitmap.is_error())
        return nullptr;
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
    if (frame.is_error())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
