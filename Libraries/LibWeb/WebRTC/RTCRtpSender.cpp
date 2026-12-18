/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebRTC/RTCPeerConnection.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <LibWebRTCClient/Client.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_sender.rs.
RTCRtpSender* web_rust_rtc_rtp_sender_create(RTCPeerConnection&, u64 sender_id, u32 ssrc);
RTCPeerConnection* web_rust_rtc_rtp_sender_connection(RTCRtpSender const*);
u64 web_rust_rtc_rtp_sender_id(RTCRtpSender const*);
u32 web_rust_rtc_rtp_sender_ssrc(RTCRtpSender const*);
void web_rust_rtc_rtp_sender_set_ssrc(RTCRtpSender*, u32 ssrc);
MediaCapture::MediaStreamTrack* web_rust_rtc_rtp_sender_track(RTCRtpSender const*);
void web_rust_rtc_rtp_sender_set_track(RTCRtpSender*, MediaCapture::MediaStreamTrack*);
void web_rust_rtc_rtp_sender_set_associated_media_stream_ids(RTCRtpSender*, ReadonlySpan<FlatPtr> ids);
bool web_rust_rtc_rtp_sender_has_transform(RTCRtpSender const*);
RTCRtpScriptTransform* web_rust_rtc_rtp_sender_script_transform(RTCRtpSender const*);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_sender.rs.
u32 web_rtc_rtp_sender_query_ssrc(u64 sender_id);
}

GC::Ref<RTCRtpSender> RTCRtpSender::create(RTCPeerConnection& connection, u64 sender_id, u32 ssrc)
{
    return *web_rust_rtc_rtp_sender_create(connection, sender_id, ssrc);
}

GC::Ref<RTCPeerConnection> RTCRtpSender::connection() const
{
    return *web_rust_rtc_rtp_sender_connection(this);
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

void RTCRtpSender::set_track(GC::Ptr<MediaCapture::MediaStreamTrack> track)
{
    web_rust_rtc_rtp_sender_set_track(this, track.ptr());
}

void RTCRtpSender::set_associated_media_stream_ids(Vector<Utf16String> ids)
{
    Vector<FlatPtr> raw_ids;
    raw_ids.ensure_capacity(ids.size());
    for (auto& id : ids)
        raw_ids.unchecked_append(move(id).into_raw());
    web_rust_rtc_rtp_sender_set_associated_media_stream_ids(this, raw_ids);
}

bool RTCRtpSender::has_transform() const
{
    return web_rust_rtc_rtp_sender_has_transform(this);
}

GC::Ptr<RTCRtpScriptTransform> RTCRtpSender::script_transform() const
{
    return web_rust_rtc_rtp_sender_script_transform(this);
}

u32 web_rtc_rtp_sender_query_ssrc(u64 sender_id)
{
    auto* client = WebRTCAgent::the().existing_client();
    if (!client)
        return 0;
    auto result = client->try_get_sender_ssrc(sender_id);
    return result.is_error() ? 0 : result.value();
}

}
