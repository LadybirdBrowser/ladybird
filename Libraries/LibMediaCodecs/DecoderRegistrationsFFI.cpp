/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/DecoderRegistrations.h>
#include <LibMediaCodecs/DecoderRegistrationsFFI.h>

LadybirdMediaVideoDecoderRegistrations ladybird_media_ffmpeg_video_decoders()
{
    auto decoders = Media::ffmpeg_video_decoders();
    return { decoders.data(), decoders.size() };
}

LadybirdMediaVideoDecoderRegistrations ladybird_media_platform_software_video_decoders()
{
    auto decoders = Media::platform_software_video_decoders();
    return { decoders.data(), decoders.size() };
}

LadybirdMediaAudioDecoderRegistrations ladybird_media_audio_decoders()
{
    auto decoders = Media::audio_decoders();
    return { decoders.data(), decoders.size() };
}
