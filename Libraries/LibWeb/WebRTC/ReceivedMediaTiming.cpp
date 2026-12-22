/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/ReceivedMediaTiming.h>

namespace Web::WebRTC {

MonotonicTime ReceivedMediaTiming::capture_time_of(u32 rtp_timestamp, u32 clock_rate, MonotonicTime arrived_at)
{
    // A frame that arrives this much later than its RTP timestamp puts it is taken to follow a stall or a jump in the
    // sender's clock, rather than a slow network.
    static constexpr auto maximum_lateness = AK::Duration::from_milliseconds(500);

    if (!m_last_rtp_timestamp.has_value()) {
        m_last_rtp_timestamp = rtp_timestamp;
        m_anchor_time = arrived_at;
        return arrived_at;
    }
    // Frames are close together, so the difference to the last one is small unless the timestamp wrapped around.
    m_elapsed_rtp_ticks += static_cast<i32>(rtp_timestamp - m_last_rtp_timestamp.value());
    m_last_rtp_timestamp = rtp_timestamp;

    // A frame can't have been captured after it arrived, so one that arrives sooner than the timing so far allows is
    // what the frames after it are timed from.
    auto capture_time = m_anchor_time + AK::Duration::from_time_units(m_elapsed_rtp_ticks - m_anchor_rtp_ticks, 1, clock_rate);
    if (capture_time > arrived_at || arrived_at - capture_time > maximum_lateness) {
        m_anchor_rtp_ticks = m_elapsed_rtp_ticks;
        m_anchor_time = arrived_at;
        return arrived_at;
    }
    return capture_time;
}

}
