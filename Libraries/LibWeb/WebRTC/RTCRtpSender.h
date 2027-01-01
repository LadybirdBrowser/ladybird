/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Types.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedStreams.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcrtpsender-interface
// RTCRtpSender is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_sender.rs.
class RTCRtpSender final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpSender, rtc_rtp_sender)

public:
    u64 sender_id() const;

    u32 ssrc() const;
    void set_ssrc(u32 ssrc);

    GC::Ptr<MediaCapture::MediaStreamTrack> track() const;

    bool has_transform() const;
    GC::Ptr<RTCRtpScriptTransform> script_transform() const;
    // Only includes transforms run by script.
    Optional<FrameTransform> frame_transform() const;
};

}
