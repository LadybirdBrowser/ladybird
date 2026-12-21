/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Bitmap.h>
#include <LibWeb/HTML/Canvas/CanvasHost.h>

namespace Web::HTML {

static Optional<Gfx::DecodedImageFrame> transparent_canvas_frame(Gfx::IntSize size)
{
    auto bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size);
    if (bitmap.is_error())
        return {};
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
    if (frame.is_error())
        return {};
    return frame.release_value();
}

extern "C" {

// What Bindings/Rust/src/html/canvas_bitmap.rs asks of LibWeb.
Gfx::DecodedImageFrame* web_canvas_transparent_frame(i32 width, i32 height);
}

// A frame of transparent black pixels of the size, in sRGB, allocated with new for the caller to take over, or null if
// a bitmap cannot have the size.
Gfx::DecodedImageFrame* web_canvas_transparent_frame(i32 width, i32 height)
{
    // NB: The pixels of a new shareable bitmap are zero, which is transparent black, so nothing writes them.
    auto frame = transparent_canvas_frame({ width, height });
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

}
