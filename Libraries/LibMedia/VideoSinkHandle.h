/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibMediaCodecs/RustProcessState.h>

namespace Media {

using VideoSinkHandle = Compositing::VideoSinkHandle;

inline VideoSinkHandle allocate_video_sink_handle()
{
    return VideoSinkHandle { ladybird_media_process_next_video_sink_handle() };
}

}
