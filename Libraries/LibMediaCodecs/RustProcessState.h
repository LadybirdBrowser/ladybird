/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibMediaCodecs/Export.h>

// The counters that C++ shares with every copy of libmedia_rust in the process.
extern "C" {
MEDIACODECS_API u64 ladybird_media_process_next_video_frame_id();
MEDIACODECS_API u64 ladybird_media_process_next_video_sink_handle();
}
