/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Types.h>

namespace Web::WebRTC {

// Times received media by its RTP timestamps, which keep its frames as far apart as they were captured, from the
// frame that arrived soonest after it was sent.
class ReceivedMediaTiming {
public:
    MonotonicTime capture_time_of(u32 rtp_timestamp, u32 clock_rate, MonotonicTime arrived_at);

private:
    // RTP timestamps wrap around every 13 hours or so, and are counted on from the first one received.
    Optional<u32> m_last_rtp_timestamp;
    i64 m_elapsed_rtp_ticks { 0 };
    i64 m_anchor_rtp_ticks { 0 };
    MonotonicTime m_anchor_time;
};

}
