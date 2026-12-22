/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Types.h>
#include <LibWeb/Forward.h>

namespace Web::WebRTC {

struct RustFrameSourceLog;

// Lists the sources of the frames that an RTCRtpReceiver receives, for getContributingSources() and
// getSynchronizationSources(). Any thread may tell it of frames.
class FrameSourceLog {
    AK_MAKE_NONCOPYABLE(FrameSourceLog);
    AK_MAKE_NONMOVABLE(FrameSourceLog);

public:
    static FrameSourceLog of(RTCRtpReceiver const&);
    ~FrameSourceLog();

    void received_frame(u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, Optional<u8> audio_level = {}, ReadonlyBytes csrc_levels = {});
    void delivered_frame(u32 ssrc, u32 rtp_timestamp);

private:
    explicit FrameSourceLog(RustFrameSourceLog const* log_with_one_reference)
        : m_log(log_with_one_reference)
    {
    }

    RustFrameSourceLog const* m_log { nullptr };
};

}
