/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/WebRTC/IncomingAudioReceiver.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
MediaCapture::MediaStreamTrack* web_rust_rtc_rtp_receiver_track(RTCRtpReceiver const*);
bool web_rust_rtc_rtp_receiver_has_transform(RTCRtpReceiver const*);
RTCRtpScriptTransform* web_rust_rtc_rtp_receiver_script_transform(RTCRtpReceiver const*);
MediaCapture::EncodedVideoSource* web_rust_rtc_rtp_receiver_encoded_video_source(RTCRtpReceiver const*);
void web_rust_rtc_rtp_receiver_set_encoded_video_source(RTCRtpReceiver*, MediaCapture::EncodedVideoSource*);
IncomingAudioReceiver* web_rust_rtc_rtp_receiver_incoming_audio(RTCRtpReceiver const*);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_receiver.rs.
u64 web_rtc_rtp_receiver_currently_running_task();
void web_rtc_rtp_receiver_release_encoded_video_source(MediaCapture::EncodedVideoSource*);
IncomingAudioReceiver* web_rtc_rtp_receiver_create_incoming_audio(RTCRtpReceiver*);
void web_rtc_rtp_receiver_release_incoming_audio(IncomingAudioReceiver*);
void web_rtc_rtp_receiver_create_video_source(RTCRtpReceiver*);
void web_rtc_rtp_receiver_request_key_frame(RTCRtpReceiver*);
void web_rtc_rtp_receiver_set_muted(RTCRtpReceiver*, bool);
void web_rtc_rtp_receiver_transform_changed(RTCRtpReceiver*);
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

IncomingAudioReceiver* web_rtc_rtp_receiver_create_incoming_audio(RTCRtpReceiver* receiver)
{
    return &IncomingAudioReceiver::create(*receiver).leak_ref();
}

void web_rtc_rtp_receiver_release_incoming_audio(IncomingAudioReceiver* incoming_audio)
{
    incoming_audio->unref();
}

void web_rtc_rtp_receiver_create_video_source(RTCRtpReceiver* receiver)
{
    auto source = MediaCapture::EncodedVideoSource::create({});
    receiver->set_encoded_video_source(source);
    receiver->track()->media().set_encoded_video_source(source);
}

void web_rtc_rtp_receiver_request_key_frame(RTCRtpReceiver* receiver)
{
    if (auto source = receiver->encoded_video_source())
        source->request_key_frame();
}

void web_rtc_rtp_receiver_set_muted(RTCRtpReceiver* receiver, bool muted)
{
    if (auto source = receiver->encoded_video_source())
        source->set_muted(muted);
    else
        receiver->track()->media().set_audio_source_muted(muted);
}

void web_rtc_rtp_receiver_transform_changed(RTCRtpReceiver* receiver)
{
    if (auto incoming_audio = receiver->incoming_audio())
        incoming_audio->set_route_for_transform(receiver->has_transform(), receiver->script_transform());
}

}
