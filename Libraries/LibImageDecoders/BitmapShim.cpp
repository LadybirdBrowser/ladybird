/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibIPC/Encoder.h>
#include <LibIPC/RawAttachment.h>
#include <LibImageDecoders/RustFFI.h>

// The functions that Libraries/LibImageDecoders/Rust/src/bitmap.rs allocates and shares frames with.

namespace ImageDecoders::FFI {

static Gfx::BitmapFormat to_gfx(BitmapFormat format)
{
    switch (format) {
    case BitmapFormat::BGRx8888:
        return Gfx::BitmapFormat::BGRx8888;
    case BitmapFormat::BGRA8888:
        return Gfx::BitmapFormat::BGRA8888;
    case BitmapFormat::RGBx8888:
        return Gfx::BitmapFormat::RGBx8888;
    case BitmapFormat::RGBA8888:
        return Gfx::BitmapFormat::RGBA8888;
    }
    VERIFY_NOT_REACHED();
}

static Gfx::AlphaType to_gfx(AlphaType alpha_type)
{
    switch (alpha_type) {
    case AlphaType::Premultiplied:
        return Gfx::AlphaType::Premultiplied;
    case AlphaType::Unpremultiplied:
        return Gfx::AlphaType::Unpremultiplied;
    }
    VERIFY_NOT_REACHED();
}

extern "C" void* ladybird_image_bitmap_create(BitmapFormat format, AlphaType alpha_type, i32 width, i32 height, u8** pixels, size_t* pitch)
{
    auto bitmap = Gfx::Bitmap::create_shareable_with_gpu_access(to_gfx(format), to_gfx(alpha_type), { width, height });
    if (bitmap.is_error())
        return nullptr;
    *pixels = bitmap.value()->scanline_u8(0);
    *pitch = bitmap.value()->pitch();
    return &bitmap.release_value().leak_ref();
}

extern "C" void ladybird_image_bitmap_ref(void* bitmap)
{
    static_cast<Gfx::Bitmap*>(bitmap)->ref();
}

extern "C" void ladybird_image_bitmap_unref(void* bitmap)
{
    static_cast<Gfx::Bitmap*>(bitmap)->unref();
}

extern "C" void ladybird_image_bitmap_premultiply(void* bitmap)
{
    static_cast<Gfx::Bitmap*>(bitmap)->set_alpha_type_destructive(Gfx::AlphaType::Premultiplied);
}

extern "C" void ladybird_image_bitmap_encode_as_frame(void* bitmap, void* context, void (*take)(void* context, ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>))
{
    auto frame = Gfx::DecodedImageFrame::create(*static_cast<Gfx::Bitmap*>(bitmap));
    if (frame.is_error())
        return;
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    if (IPC::encode_pixels_of_frame(encoder, frame.value()).is_error())
        return;
    auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
    take(context, buffer.data().span(), attachments);
}

}
