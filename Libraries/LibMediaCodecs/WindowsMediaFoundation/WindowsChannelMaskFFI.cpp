/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibAudio/WindowsChannelMask.h>
#include <LibMediaCodecs/WindowsMediaFoundation/WindowsChannelMaskFFI.h>

LadybirdMediaError ladybird_media_windows_channel_mask_to_channel_map(u32 channel_mask, Audio::ChannelMap* channel_map)
{
    auto channel_map_or_error = Audio::windows_channel_mask_to_channel_map(channel_mask);
    if (channel_map_or_error.is_error())
        return Media::to_ffi_error(channel_map_or_error.error());
    *channel_map = channel_map_or_error.release_value();
    return { .code = 0, .string_literal = { nullptr, 0 } };
}
