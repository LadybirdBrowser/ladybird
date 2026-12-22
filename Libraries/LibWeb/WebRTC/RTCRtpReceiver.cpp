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
#include <LibWeb/WebRTC/IncomingAudioReceiver.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
RTCRtpReceiver* web_rust_rtc_rtp_receiver_create(Bindings::MediaStreamTrackKind);
MediaCapture::MediaStreamTrack* web_rust_rtc_rtp_receiver_track(RTCRtpReceiver const*);
bool web_rust_rtc_rtp_receiver_has_transform(RTCRtpReceiver const*);
RTCRtpScriptTransform* web_rust_rtc_rtp_receiver_script_transform(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_for_each_associated_remote_stream(RTCRtpReceiver const*, void* context, void (*callback)(void*, MediaCapture::MediaStream*));
void web_rust_rtc_rtp_receiver_set_associated_remote_streams(RTCRtpReceiver*, ReadonlySpan<GC::Ref<MediaCapture::MediaStream>>);
MediaCapture::EncodedVideoSource* web_rust_rtc_rtp_receiver_encoded_video_source(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_set_encoded_video_source(RTCRtpReceiver*, MediaCapture::EncodedVideoSource*);
IncomingAudioReceiver* web_rust_rtc_rtp_receiver_incoming_audio(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_set_incoming_audio(RTCRtpReceiver*, IncomingAudioReceiver*);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
u64 web_rtc_rtp_receiver_currently_running_task();
void web_rtc_rtp_receiver_release_encoded_video_source(MediaCapture::EncodedVideoSource*);
void web_rtc_rtp_receiver_release_incoming_audio(IncomingAudioReceiver*);
void web_rtc_rtp_receiver_transform_changed(RTCRtpReceiver*);
}

GC::Ref<RTCRtpReceiver> RTCRtpReceiver::create(Bindings::MediaStreamTrackKind kind)
{
    GC::Ref receiver = *web_rust_rtc_rtp_receiver_create(kind);
    if (kind == Bindings::MediaStreamTrackKind::Audio) {
        auto incoming_audio = IncomingAudioReceiver::create(receiver);
        web_rust_rtc_rtp_receiver_set_incoming_audio(receiver.ptr(), &incoming_audio.leak_ref());
    }
    return receiver;
}

GC::Ref<MediaCapture::MediaStreamTrack> RTCRtpReceiver::track() const
{
    return *web_rust_rtc_rtp_receiver_track(this);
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

RefPtr<IncomingAudioReceiver> RTCRtpReceiver::incoming_audio() const
{
    return web_rust_rtc_rtp_receiver_incoming_audio(this);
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

void web_rtc_rtp_receiver_release_incoming_audio(IncomingAudioReceiver* incoming_audio)
{
    incoming_audio->unref();
}

void web_rtc_rtp_receiver_transform_changed(RTCRtpReceiver* receiver)
{
    if (auto incoming_audio = receiver->incoming_audio())
        incoming_audio->set_route_for_transform(receiver->has_transform(), receiver->script_transform());
}

}
