/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/FrameSourceLog.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/frame_source_log.rs.
void web_rust_rtc_frame_source_log_release(RustFrameSourceLog const*);
void web_rust_rtc_frame_source_log_received_frame(RustFrameSourceLog const*, u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, i32 audio_level, ReadonlyBytes csrc_levels);
void web_rust_rtc_frame_source_log_delivered_frame(RustFrameSourceLog const*, u32 ssrc, u32 rtp_timestamp);

// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
RustFrameSourceLog const* web_rust_rtc_rtp_receiver_acquire_frame_source_log(RTCRtpReceiver const*);
}

FrameSourceLog FrameSourceLog::of(RTCRtpReceiver const& receiver)
{
    return FrameSourceLog { web_rust_rtc_rtp_receiver_acquire_frame_source_log(&receiver) };
}

FrameSourceLog::~FrameSourceLog()
{
    web_rust_rtc_frame_source_log_release(m_log);
}

void FrameSourceLog::received_frame(u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, Optional<u8> audio_level, ReadonlyBytes csrc_levels)
{
    web_rust_rtc_frame_source_log_received_frame(m_log, ssrc, rtp_timestamp, csrcs, audio_level.has_value() ? static_cast<i32>(*audio_level) : -1, csrc_levels);
}

void FrameSourceLog::delivered_frame(u32 ssrc, u32 rtp_timestamp)
{
    web_rust_rtc_frame_source_log_delivered_frame(m_log, ssrc, rtp_timestamp);
}

}
