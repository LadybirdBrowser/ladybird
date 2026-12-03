/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/Math.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebRTC/RTCRtpCapabilities.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCSFrameReceiverTransform.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCRtpReceiver);

// Called by Bindings/Rust/src/web_rtc/rtc_track_event.rs.
extern "C" RTCRtpReceiver* web_rtc_rtp_receiver_from_wrapper(JS::Object*);
extern "C" JS::Object* web_rtc_rtp_receiver_wrap(JS::Realm*, RTCRtpReceiver*);
RTCRtpReceiver* web_rtc_rtp_receiver_from_wrapper(JS::Object* object) { return Bindings::impl_from<RTCRtpReceiver>(object); }
JS::Object* web_rtc_rtp_receiver_wrap(JS::Realm* realm, RTCRtpReceiver* object) { return Bindings::wrap(Bindings::host_defined_wrapper_world(*realm), *realm, GC::Ref { *object }).ptr(); }

GC::Ref<RTCRtpReceiver> RTCRtpReceiver::create(Bindings::MediaStreamTrackKind kind)
{
    auto track = MediaCapture::MediaStreamTrack::create(kind);
    return GC::Heap::the().allocate<RTCRtpReceiver>(track);
}

RTCRtpReceiver::RTCRtpReceiver(GC::Ref<MediaCapture::MediaStreamTrack> track)
    : m_track(track)
{
}

RTCRtpReceiver::~RTCRtpReceiver() = default;

void RTCRtpReceiver::received_frame(u32 ssrc, u32 rtp_timestamp, Vector<u32> csrcs, Optional<u8> audio_level, Vector<u8> csrc_levels)
{
    // A script transform can discard frames or return them later.
    if (m_pending_frames.size() >= 256)
        m_pending_frames.remove(0);
    m_pending_frames.append({ ssrc, rtp_timestamp, move(csrcs), audio_level, move(csrc_levels) });
}

void RTCRtpReceiver::delivered_frame(u32 ssrc, u32 rtp_timestamp, double timestamp)
{
    auto frame = m_pending_frames.find_if([&](auto const& item) { return item.ssrc == ssrc && item.rtp_timestamp == rtp_timestamp; });
    if (frame.is_end())
        return;
    auto update = [&](auto& sources, u32 id, Optional<u8> level) {
        sources.remove_all_matching([&](auto const& item) { return item.source == id || item.timestamp < timestamp - 10'000; });
        typename RemoveReference<decltype(sources)>::ValueType source {};
        source.source = id;
        source.timestamp = timestamp;
        source.rtp_timestamp = rtp_timestamp;
        if (level.has_value())
            source.audio_level = *level == 127 ? 0 : AK::pow(10.0, -static_cast<double>(*level) / 20);
        sources.prepend(move(source));
    };
    update(m_synchronization_sources, frame->ssrc, frame->audio_level);
    for (size_t i = 0; i < frame->csrcs.size(); ++i)
        update(m_contributing_sources, frame->csrcs[i], i < frame->csrc_levels.size() ? Optional<u8>(frame->csrc_levels[i]) : Optional<u8> {});
    m_pending_frames.remove(frame.index());
}

void RTCRtpReceiver::expire_sources()
{
    auto task = HTML::main_thread_event_loop().currently_running_task();
    if (task && m_last_query_task == task->id().value())
        return;
    m_last_query_task = task ? Optional<u64>(task->id().value()) : Optional<u64> {};
    auto cutoff = HighResolutionTime::unsafe_shared_current_time() - HighResolutionTime::estimated_monotonic_time_of_the_unix_epoch() - 10'000;
    auto expired = [&](auto const& item) { return item.timestamp < cutoff; };
    m_contributing_sources.remove_all_matching(expired);
    m_synchronization_sources.remove_all_matching(expired);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcontributingsources
Vector<Bindings::RTCRtpContributingSource> RTCRtpReceiver::get_contributing_sources()
{
    expire_sources();
    return m_contributing_sources;
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getsynchronizationsources
Vector<Bindings::RTCRtpSynchronizationSource> RTCRtpReceiver::get_synchronization_sources()
{
    expire_sources();
    return m_synchronization_sources;
}

void RTCRtpReceiver::set_encoded_video_source(NonnullRefPtr<MediaCapture::EncodedVideoSource> source)
{
    m_encoded_video_source = move(source);
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcapabilities
Optional<Bindings::RTCRtpCapabilities> RTCRtpReceiver::get_capabilities(Utf16View kind)
{
    return capabilities_for_receiving(kind);
}

GC::Ref<MediaCapture::MediaStreamTrack> RTCRtpReceiver::track() const { return m_track; }

void RTCRtpReceiver::set_associated_remote_streams(Vector<GC::Ref<MediaCapture::MediaStream>>&& streams)
{
    m_associated_remote_streams = move(streams);
}

void RTCRtpReceiver::visit_edges(JS::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_track);
    visitor.visit(m_transform);
    for (auto& stream : m_associated_remote_streams)
        visitor.visit(stream);
}

RTCRtpReceiverTransform RTCRtpReceiver::transform() const
{
    if (!m_transform)
        return Empty {};
    if (auto* script_transform = as_if<RTCRtpScriptTransform>(*m_transform))
        return GC::Ref { *script_transform };
    if (auto* sframe_transform = as_if<RTCSFrameReceiverTransform>(*m_transform))
        return GC::Ref { *sframe_transform };
    return Empty {};
}

// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpreceiver-transform
WebIDL::ExceptionOr<void> RTCRtpReceiver::set_transform(RTCRtpReceiverTransform value)
{
    // NB: A script transform belongs to the first sender or receiver it's set on, even once it's replaced there.
    auto* new_script_transform = value.get_pointer<GC::Ref<RTCRtpScriptTransform>>();
    if (new_script_transform && (*new_script_transform)->has_owner())
        return WebIDL::InvalidStateError::create("The transform is already in use"_utf16);
    if (new_script_transform)
        (*new_script_transform)->set_has_owner();

    if (auto* old_script_transform = m_transform ? as_if<RTCRtpScriptTransform>(*m_transform) : nullptr)
        old_script_transform->detach();
    m_transform = value.visit(
        [](Empty) -> GC::Ptr<Bindings::Wrappable> { return nullptr; },
        [](GC::Ref<RTCSFrameReceiverTransform> const& t) -> GC::Ptr<Bindings::Wrappable> { return t.ptr(); },
        [](GC::Ref<RTCRtpScriptTransform> const& t) -> GC::Ptr<Bindings::Wrappable> { return t.ptr(); });
    dbgln_if(WEBRTC_DEBUG, "RTCRtpReceiver::set_transform: transform set={}", m_transform != nullptr);
    return {};
}

}
