/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibMedia/Export.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/HardwareVideoDecoders.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

// The decoders hosted by the VideoDecoderServer, reached through RemoteVideoDecoder.
MEDIA_API DelegatedVideoDecoderSet remote_video_decoders();
MEDIA_API ReadonlySpan<VideoDecoderRegistration> ffmpeg_video_decoders();
MEDIA_API ReadonlySpan<VideoDecoderRegistration> platform_software_video_decoders();
// Decoders of uncompressed video, which only copy it.
MEDIA_API ReadonlySpan<VideoDecoderRegistration> raw_video_decoders();
MEDIA_API ReadonlySpan<AudioDecoderRegistration> audio_decoders();

}
