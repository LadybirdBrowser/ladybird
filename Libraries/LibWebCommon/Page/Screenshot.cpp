/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/MemoryStream.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/JPEGWriter.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibWebCommon/Page/Screenshot.h>

namespace Web {

// Scale the framebuffer to the canvas size by picking the nearest source pixel.
ErrorOr<NonnullRefPtr<Gfx::Bitmap>> scale_screenshot(Gfx::Bitmap const& framebuffer, Gfx::IntSize canvas_size)
{
    if (framebuffer.size() == canvas_size)
        return NonnullRefPtr { const_cast<Gfx::Bitmap&>(framebuffer) };

    auto canvas = TRY(Gfx::Bitmap::create(framebuffer.format(), framebuffer.alpha_type(), canvas_size));
    for (int y = 0; y < canvas_size.height(); y++) {
        auto source_y = min(framebuffer.height() - 1, static_cast<int>((static_cast<double>(y) + 0.5) * framebuffer.height() / canvas_size.height()));
        for (int x = 0; x < canvas_size.width(); x++) {
            auto source_x = min(framebuffer.width() - 1, static_cast<int>((static_cast<double>(x) + 0.5) * framebuffer.width() / canvas_size.width()));
            canvas->set_pixel(x, y, framebuffer.get_pixel(source_x, source_y));
        }
    }
    return canvas;
}

ErrorOr<String> encode_screenshot_as_base64(Gfx::Bitmap const& canvas, Optional<u8> jpeg_quality)
{
    ByteBuffer encoded;
    if (jpeg_quality.has_value()) {
        AllocatingMemoryStream stream;
        Gfx::JPEGEncoderOptions options;
        options.quality = *jpeg_quality;
        TRY(Gfx::JPEGWriter::encode(stream, canvas, options));
        encoded = TRY(stream.read_until_eof());
    } else {
        encoded = TRY(Gfx::PNGWriter::encode(canvas));
    }
    return encode_base64(encoded);
}

}
