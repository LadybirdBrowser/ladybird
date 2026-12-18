/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RTCRtpSender.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcrtpsender-interface
// RTCRtpSender is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_sender.rs.
class RTCRtpSender final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpSender, rtc_rtp_sender)

public:
    [[nodiscard]] static GC::Ref<RTCRtpSender> create(RTCPeerConnection&, u64 sender_id, u32 ssrc);

    GC::Ref<RTCPeerConnection> connection() const;
    u64 sender_id() const;

    u32 ssrc() const;
    void set_ssrc(u32 ssrc);

    GC::Ptr<MediaCapture::MediaStreamTrack> track() const;
    void set_track(GC::Ptr<MediaCapture::MediaStreamTrack>);

    void set_associated_media_stream_ids(Vector<Utf16String>);

    bool has_transform() const;
    GC::Ptr<RTCRtpScriptTransform> script_transform() const;
};

}
