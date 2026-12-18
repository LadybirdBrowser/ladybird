/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Bindings/MediaStreamTrack.h>
#include <LibWeb/Bindings/RTCRtpReceiver.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::MediaCapture {

class EncodedVideoSource;

}

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
// RTCRtpReceiver is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
class RTCRtpReceiver final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpReceiver, rtc_rtp_receiver)

public:
    [[nodiscard]] static GC::Ref<RTCRtpReceiver> create(Bindings::MediaStreamTrackKind);

    GC::Ref<MediaCapture::MediaStreamTrack> track() const;

    void received_frame(u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, Optional<u8> audio_level = {}, ReadonlyBytes csrc_levels = {});
    void delivered_frame(u32 ssrc, u32 rtp_timestamp, double timestamp);

    bool has_transform() const;
    GC::Ptr<RTCRtpScriptTransform> script_transform() const;

    // [[AssociatedRemoteMediaStreams]]
    GC::RootVector<GC::Ref<MediaCapture::MediaStream>> associated_remote_streams() const;
    void set_associated_remote_streams(GC::RootVector<GC::Ref<MediaCapture::MediaStream>> const&);

    // What the receiver receives video from, which its track and that track's clones share.
    RefPtr<MediaCapture::EncodedVideoSource> encoded_video_source() const;
    void set_encoded_video_source(NonnullRefPtr<MediaCapture::EncodedVideoSource>);
};

}
