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
