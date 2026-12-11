/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibAudio/CoreAudioChannelLayout.h>
#include <LibMediaCodecs/AudioToolbox/CoreAudioChannelLayoutFFI.h>

#include <AudioToolbox/AudioFormat.h>

LadybirdMediaError ladybird_media_core_audio_channel_layout_to_channel_map(AudioChannelLayout const* channel_layout, u32 channel_layout_size, Audio::ChannelMap* channel_map)
{
    auto channel_map_or_error = Audio::core_audio_channel_layout_to_channel_map(*channel_layout, channel_layout_size);
    if (channel_map_or_error.is_error())
        return Media::to_ffi_error(channel_map_or_error.error());
    *channel_map = channel_map_or_error.release_value();
    return { .code = 0, .string_literal = { nullptr, 0 } };
}
