/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/NonnullOwnPtr.h>
#include <LibImageDecoders/RustFFI.h>

#define WUFFS_IMPLEMENTATION

#define WUFFS_CONFIG__STATIC_FUNCTIONS
#define WUFFS_CONFIG__MODULES
#define WUFFS_CONFIG__MODULE__BASE__CORE
#define WUFFS_CONFIG__MODULE__BASE__INTERFACES
#define WUFFS_CONFIG__MODULE__BASE__PIXCONV
#define WUFFS_CONFIG__MODULE__GIF
#define WUFFS_CONFIG__MODULE__LZW

#include <wuffs/wuffs-v0.3.c>

// The functions that Libraries/LibImageDecoders/Rust/src/gif.rs decodes GIFs with.

namespace {

struct Decoder {
    AK_ALLOC_WITH_KMALLOC;

    wuffs_gif__decoder decoder;
    wuffs_base__io_buffer data;
    wuffs_base__pixel_config canvas_config;
    ByteBuffer work_buffer;
    bool overwrites_instead_of_blending;
};

}

namespace ImageDecoders::FFI {

extern "C" void* ladybird_gif_open(ReadonlyBytes data, Gfx::IntSize* size)
{
    auto decoder = make<Decoder>();
    auto status = wuffs_gif__decoder__initialize(&decoder->decoder, sizeof__wuffs_gif__decoder(), WUFFS_VERSION, WUFFS_INITIALIZE__ALREADY_ZEROED);
    if (!wuffs_base__status__is_ok(&status))
        return nullptr;
    wuffs_gif__decoder__set_quirk_enabled(&decoder->decoder, WUFFS_GIF__QUIRK_IGNORE_TOO_MUCH_PIXEL_DATA, true);

    decoder->data = wuffs_base__ptr_u8__reader(const_cast<u8*>(data.data()), data.size(), true);
    auto image_config = wuffs_base__null_image_config();
    status = wuffs_gif__decoder__decode_image_config(&decoder->decoder, &image_config, &decoder->data);
    if (!wuffs_base__status__is_ok(&status))
        return nullptr;

    auto width = wuffs_base__pixel_config__width(&image_config.pixcfg);
    auto height = wuffs_base__pixel_config__height(&image_config.pixcfg);
    // NB: A GIF gives sizes and positions in 16 bits.
    *size = { static_cast<int>(width), static_cast<int>(height) };
    wuffs_base__pixel_config__set(&decoder->canvas_config, WUFFS_BASE__PIXEL_FORMAT__BGRA_NONPREMUL, WUFFS_BASE__PIXEL_SUBSAMPLING__NONE, width, height);
    return decoder.leak_ptr();
}

extern "C" void ladybird_gif_close(void* decoder)
{
    delete static_cast<Decoder*>(decoder);
}

extern "C" GifStatus ladybird_gif_next_frame(void* opaque_decoder, GifFrame* frame)
{
    auto& decoder = *static_cast<Decoder*>(opaque_decoder);
    auto frame_config = wuffs_base__null_frame_config();
    auto status = wuffs_gif__decoder__decode_frame_config(&decoder.decoder, &frame_config, &decoder.data);
    if (status.repr == wuffs_base__note__end_of_data)
        return GifStatus::EndOfFile;
    if (!wuffs_base__status__is_ok(&status))
        return GifStatus::Failed;

    auto disposal_of = [](wuffs_base__animation_disposal disposal) {
        switch (disposal) {
        case WUFFS_BASE__ANIMATION_DISPOSAL__RESTORE_BACKGROUND:
            return GifDisposal::RestoreBackground;
        case WUFFS_BASE__ANIMATION_DISPOSAL__RESTORE_PREVIOUS:
            return GifDisposal::RestorePrevious;
        default:
            return GifDisposal::None;
        }
    };
    auto bounds = wuffs_base__frame_config__bounds(&frame_config);
    *frame = {
        .duration_in_milliseconds = static_cast<u32>(wuffs_base__frame_config__duration(&frame_config) / WUFFS_BASE__FLICKS_PER_MILLISECOND),
        .x = bounds.min_incl_x,
        .y = bounds.min_incl_y,
        .width = wuffs_base__rect_ie_u32__width(&bounds),
        .height = wuffs_base__rect_ie_u32__height(&bounds),
        .disposal = disposal_of(wuffs_base__frame_config__disposal(&frame_config)),
    };
    decoder.overwrites_instead_of_blending = wuffs_base__frame_config__overwrite_instead_of_blend(&frame_config);
    return GifStatus::Ok;
}

extern "C" bool ladybird_gif_draw_frame(void* opaque_decoder, Bytes canvas, u32* drawn_row_end)
{
    *drawn_row_end = 0;
    auto& decoder = *static_cast<Decoder*>(opaque_decoder);
    wuffs_base__pixel_buffer pixel_buffer {};
    auto status = wuffs_base__pixel_buffer__set_from_slice(&pixel_buffer, &decoder.canvas_config, wuffs_base__make_slice_u8(canvas.data(), canvas.size()));
    if (!wuffs_base__status__is_ok(&status))
        return false;
    if (decoder.work_buffer.try_resize(wuffs_gif__decoder__workbuf_len(&decoder.decoder).max_incl).is_error())
        return false;

    auto blend = decoder.overwrites_instead_of_blending ? WUFFS_BASE__PIXEL_BLEND__SRC : WUFFS_BASE__PIXEL_BLEND__SRC_OVER;
    status = wuffs_gif__decoder__decode_frame(&decoder.decoder, &pixel_buffer, &decoder.data, blend, wuffs_base__make_slice_u8(decoder.work_buffer.data(), decoder.work_buffer.size()), nullptr);
    *drawn_row_end = wuffs_gif__decoder__frame_dirty_rect(&decoder.decoder).max_excl_y;
    return wuffs_base__status__is_ok(&status);
}

extern "C" u32 ladybird_gif_loop_count(void* decoder)
{
    return wuffs_gif__decoder__num_animation_loops(&static_cast<Decoder*>(decoder)->decoder);
}

}
