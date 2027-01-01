/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_sender.rs.
u64 web_rust_rtc_rtp_sender_id(RTCRtpSender const*);
u32 web_rust_rtc_rtp_sender_ssrc(RTCRtpSender const*);
void web_rust_rtc_rtp_sender_set_ssrc(RTCRtpSender*, u32 ssrc);
MediaCapture::MediaStreamTrack* web_rust_rtc_rtp_sender_track(RTCRtpSender const*);
bool web_rust_rtc_rtp_sender_has_transform(RTCRtpSender const*);
RTCRtpScriptTransform* web_rust_rtc_rtp_sender_script_transform(RTCRtpSender const*);
EncodedStreams* web_rust_rtc_rtp_sender_encoded_streams(RTCRtpSender const*);
}

u64 RTCRtpSender::sender_id() const
{
    return web_rust_rtc_rtp_sender_id(this);
}

u32 RTCRtpSender::ssrc() const
{
    return web_rust_rtc_rtp_sender_ssrc(this);
}

void RTCRtpSender::set_ssrc(u32 ssrc)
{
    web_rust_rtc_rtp_sender_set_ssrc(this, ssrc);
}

GC::Ptr<MediaCapture::MediaStreamTrack> RTCRtpSender::track() const
{
    return web_rust_rtc_rtp_sender_track(this);
}

bool RTCRtpSender::has_transform() const
{
    return web_rust_rtc_rtp_sender_has_transform(this);
}

GC::Ptr<RTCRtpScriptTransform> RTCRtpSender::script_transform() const
{
    return web_rust_rtc_rtp_sender_script_transform(this);
}

Optional<FrameTransform> RTCRtpSender::frame_transform() const
{
    if (GC::Ptr script_transform = this->script_transform())
        return FrameTransform { *script_transform };
    if (auto* streams = web_rust_rtc_rtp_sender_encoded_streams(this))
        return FrameTransform { NonnullRefPtr { *streams } };
    return {};
}

}
