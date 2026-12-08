/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/HardwareVideoDecoders.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

MEDIACODECS_API ReadonlySpan<VideoDecoderRegistration> ffmpeg_video_decoders();
MEDIACODECS_API ReadonlySpan<VideoDecoderRegistration> platform_software_video_decoders();
MEDIACODECS_API ReadonlySpan<AudioDecoderRegistration> audio_decoders();

}
