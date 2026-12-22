/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/StdLibExtras.h>
#include <AK/Types.h>
#include <LibMediaCodecs/CodecID.h>

namespace Web::WebRTC {

// An encoded frame on its way through a script transform: to the worker that transforms it, and back again.
struct EncodedFrame {
    ByteBuffer payload;
    u32 ssrc { 0 };
    u8 payload_type { 0 };
    u32 rtp_timestamp { 0 };
    // An audio frame is the payload of one RTP packet.
    u16 sequence_number { 0 };

    struct Video {
        Media::CodecID codec { Media::CodecID::Unknown };
        bool is_key_frame { false };
        // Counts the frames given to the transform, so that one it doesn't hand back is missed.
        u64 frame_id { 0 };
        // Which of the sender's tracks a frame on its way out was encoded from, so that a frame the transform hands
        // back after the track was replaced is not sent as the new track's. Zero for a frame that was received.
        u64 sender_pipeline { 0 };
        // The source a received frame came from, so that one the transform hands back after the receiver was given
        // another source is not taken for the new source's, whose frames are counted from their own start.
        u64 receiver_id { 0 };
    };
    Optional<Video> video;
};

// The backend stamps each frame with its own clock and then moves the clock on by the duration given with the frame.
// Given the time since the frame before, the clock keeps the pace of the frames, one frame late, and goes on past the
// time that nothing was sent, such as while a track's output was disabled. A first frame has the given duration.
inline u32 duration_since_last_sent_frame_micros(Optional<u32>& last_sent_rtp_timestamp, u32 rtp_timestamp, u32 clock_rate, u32 first_frame_duration_micros)
{
    static constexpr u32 maximum_frame_duration_micros = 5'000'000;
    auto duration_micros = first_frame_duration_micros;
    if (last_sent_rtp_timestamp.has_value()) {
        // RTP timestamps wrap around, and so does their difference.
        u32 ticks = rtp_timestamp - last_sent_rtp_timestamp.value();
        duration_micros = static_cast<u32>(min<u64>(static_cast<u64>(ticks) * 1'000'000 / clock_rate, maximum_frame_duration_micros));
    }
    last_sent_rtp_timestamp = rtp_timestamp;
    return duration_micros;
}

}
