/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/HeldVideoPicture.h>

namespace MediaClient {

static intptr_t shared_memory_of(Core::AnonymousBuffer const& buffer)
{
#if defined(AK_OS_WINDOWS)
    return reinterpret_cast<intptr_t>(buffer.handle().native());
#else
    return buffer.fd();
#endif
}

bool HeldVideoPicture::can_lend(Media::VideoFrame const& picture)
{
    // FIXME: Hand over pictures that are held in surfaces.
    return picture.storage().pixel_buffer().is_valid() && !picture.metadata().alpha_type.has_value();
}

RustFFI::FfiVideoPicture HeldVideoPicture::to_ffi() const
{
    auto const& metadata = picture.metadata();
    auto buffer = picture.storage().pixel_buffer();
    auto const& cicp = metadata.color_metadata.cicp;
    return {
        .width = metadata.size.width(),
        .height = metadata.size.height(),
        .bit_depth = metadata.bit_depth,
        .subsampled_x = metadata.subsampling.x(),
        .subsampled_y = metadata.subsampling.y(),
        .color_primaries = to_underlying(cicp.color_primaries()),
        .transfer_characteristics = to_underlying(cicp.transfer_characteristics()),
        .matrix_coefficients = to_underlying(cicp.matrix_coefficients()),
        .video_full_range_flag = to_underlying(cicp.video_full_range_flag()),
        .shared_memory = shared_memory_of(buffer),
        .shared_memory_size = buffer.size(),
    };
}

void HeldVideoPicture::release(void* context)
{
    auto* held_picture = static_cast<HeldVideoPicture*>(context);
    auto on_released = move(held_picture->on_released);
    delete held_picture;
    on_released();
}

}
