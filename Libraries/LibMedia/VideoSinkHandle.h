/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Types.h>
#include <LibMediaCodecs/RustProcessState.h>

namespace Media {

// Opaque, process-unique reference to a registered video producer, resolved to a DisplayingVideoSink later.
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, VideoSinkHandle);

inline VideoSinkHandle allocate_video_sink_handle()
{
    return VideoSinkHandle { ladybird_media_process_next_video_sink_handle() };
}

}
