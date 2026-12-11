/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibMediaCodecs/VocabularyRustFFI.h>

namespace Media {

constexpr bool video_frame_exceeds_limits(u64 width, u64 height)
{
    return width > MAX_VIDEO_FRAME_DIMENSION || height > MAX_VIDEO_FRAME_DIMENSION || width * height > MAX_VIDEO_FRAME_AREA;
}

constexpr bool audio_sample_rate_is_outside_limits(u64 sample_rate)
{
    return sample_rate < MIN_AUDIO_SAMPLE_RATE || sample_rate > MAX_AUDIO_SAMPLE_RATE;
}

}
