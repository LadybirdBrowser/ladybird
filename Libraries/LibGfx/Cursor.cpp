/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Bitmap.h>
#include <LibGfx/Cursor.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>

namespace Gfx {

bool ImageCursor::operator==(ImageCursor const& other) const
{
    // NB: Bitmaps can share their pixels, as each view of the frame of an image does.
    auto pixels = [](ImageCursor const& cursor) { return cursor.bitmap.is_valid() ? cursor.bitmap.bitmap()->scanline_u8(0) : nullptr; };
    return hotspot == other.hotspot && pixels(*this) == pixels(other);
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::ImageCursor const& image_cursor)
{
    TRY(encoder.encode(image_cursor.bitmap));
    TRY(encoder.encode(image_cursor.hotspot));
    return {};
}

template<>
ErrorOr<Gfx::ImageCursor> decode(Decoder& decoder)
{
    Gfx::ImageCursor result;
    result.bitmap = TRY(decoder.decode<Gfx::ShareableBitmap>());
    result.hotspot = TRY(decoder.decode<Gfx::IntPoint>());
    return result;
}

}
