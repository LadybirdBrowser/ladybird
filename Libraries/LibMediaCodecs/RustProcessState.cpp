/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibMediaCodecs/RustProcessState.h>

u64 ladybird_media_process_next_video_frame_id()
{
    static Atomic<u64> s_next_id { 1 };
    return s_next_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
}

u64 ladybird_media_process_next_video_sink_handle()
{
    static Atomic<u64> s_next_handle { 1 };
    return s_next_handle.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
}
