/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
RTCRtpReceiver* web_rust_rtc_rtp_receiver_create(Bindings::MediaStreamTrackKind);
MediaCapture::MediaStreamTrack* web_rust_rtc_rtp_receiver_track(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_received_frame(RTCRtpReceiver*, u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, i32 audio_level, ReadonlyBytes csrc_levels);
void web_rust_rtc_rtp_receiver_delivered_frame(RTCRtpReceiver*, u32 ssrc, u32 rtp_timestamp, double timestamp);
bool web_rust_rtc_rtp_receiver_has_transform(RTCRtpReceiver const*);
RTCRtpScriptTransform* web_rust_rtc_rtp_receiver_script_transform(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_for_each_associated_remote_stream(RTCRtpReceiver const*, void* context, void (*callback)(void*, MediaCapture::MediaStream*));
void web_rust_rtc_rtp_receiver_set_associated_remote_streams(RTCRtpReceiver*, ReadonlySpan<GC::Ref<MediaCapture::MediaStream>>);
MediaCapture::EncodedVideoSource* web_rust_rtc_rtp_receiver_encoded_video_source(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_set_encoded_video_source(RTCRtpReceiver*, MediaCapture::EncodedVideoSource*);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
u64 web_rtc_rtp_receiver_currently_running_task();
void web_rtc_rtp_receiver_release_encoded_video_source(MediaCapture::EncodedVideoSource*);
}

GC::Ref<RTCRtpReceiver> RTCRtpReceiver::create(Bindings::MediaStreamTrackKind kind)
{
    return *web_rust_rtc_rtp_receiver_create(kind);
}

GC::Ref<MediaCapture::MediaStreamTrack> RTCRtpReceiver::track() const
{
    return *web_rust_rtc_rtp_receiver_track(this);
}

void RTCRtpReceiver::received_frame(u32 ssrc, u32 rtp_timestamp, ReadonlySpan<u32> csrcs, Optional<u8> audio_level, ReadonlyBytes csrc_levels)
{
    web_rust_rtc_rtp_receiver_received_frame(this, ssrc, rtp_timestamp, csrcs, audio_level.has_value() ? static_cast<i32>(*audio_level) : -1, csrc_levels);
}

void RTCRtpReceiver::delivered_frame(u32 ssrc, u32 rtp_timestamp, double timestamp)
{
    web_rust_rtc_rtp_receiver_delivered_frame(this, ssrc, rtp_timestamp, timestamp);
}

bool RTCRtpReceiver::has_transform() const
{
    return web_rust_rtc_rtp_receiver_has_transform(this);
}

GC::Ptr<RTCRtpScriptTransform> RTCRtpReceiver::script_transform() const
{
    return web_rust_rtc_rtp_receiver_script_transform(this);
}

GC::RootVector<GC::Ref<MediaCapture::MediaStream>> RTCRtpReceiver::associated_remote_streams() const
{
    GC::RootVector<GC::Ref<MediaCapture::MediaStream>> streams;
    web_rust_rtc_rtp_receiver_for_each_associated_remote_stream(this, &streams, [](void* context, MediaCapture::MediaStream* stream) {
        static_cast<GC::RootVector<GC::Ref<MediaCapture::MediaStream>>*>(context)->append(*stream);
    });
    return streams;
}

void RTCRtpReceiver::set_associated_remote_streams(GC::RootVector<GC::Ref<MediaCapture::MediaStream>> const& streams)
{
    web_rust_rtc_rtp_receiver_set_associated_remote_streams(this, streams.span());
}

RefPtr<MediaCapture::EncodedVideoSource> RTCRtpReceiver::encoded_video_source() const
{
    return web_rust_rtc_rtp_receiver_encoded_video_source(this);
}

void RTCRtpReceiver::set_encoded_video_source(NonnullRefPtr<MediaCapture::EncodedVideoSource> source)
{
    web_rust_rtc_rtp_receiver_set_encoded_video_source(this, &source.leak_ref());
}

u64 web_rtc_rtp_receiver_currently_running_task()
{
    auto task_id = HTML::main_thread_event_loop().currently_running_task_id();
    return task_id.has_value() ? task_id->value() : 0;
}

void web_rtc_rtp_receiver_release_encoded_video_source(MediaCapture::EncodedVideoSource* source)
{
    source->unref();
}

}
