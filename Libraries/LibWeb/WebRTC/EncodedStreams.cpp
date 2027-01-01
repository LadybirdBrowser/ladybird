/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/WebRTC/EncodedStreams.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>

namespace Web::WebRTC {

namespace {

// Keep window state on the main thread because any thread delivering frames may release the last stream reference.
struct EncodedStreamsOnMainThread {
    GC::Weak<HTML::EnvironmentSettingsObject> settings_object;
    GC::Weak<RTCRtpScriptTransformer> transformer;
    Function<void(EncodedFrame)> on_frame_written;
};

}

static HashMap<u64, EncodedStreamsOnMainThread>& encoded_streams_on_main_thread()
{
    static NeverDestroyed<HashMap<u64, EncodedStreamsOnMainThread>> map;
    return *map;
}

// Use the high bit to distinguish these routes from RTCRtpScriptTransform routes.
static constexpr u64 FIRST_TRANSFORM_ID = 1ull << 63;

NonnullRefPtr<EncodedStreams> EncodedStreams::create(HTML::EnvironmentSettingsObject& settings_object, RTCRtpScriptTransformer& transformer)
{
    static u64 next_transform_id = FIRST_TRANSFORM_ID;
    auto streams = adopt_ref(*new EncodedStreams(next_transform_id++));
    encoded_streams_on_main_thread().set(streams->transform_id(), { .settings_object = settings_object, .transformer = transformer, .on_frame_written = {} });

    auto write_encoded_data = GC::create_function(GC::Heap::the(), GC::captures(streams), [](auto& streams, ErrorOr<EncodedFrame> written) {
        if (written.is_error()) {
            dbgln_if(WEBRTC_DEBUG, "EncodedStreams: got no frame for id={}: {}", streams->transform_id(), written.error());
            return;
        }
        streams->did_write_frame(written.release_value());
    });
    transformer.set_write_encoded_data_algorithm(write_encoded_data);
    return streams;
}

EncodedStreams::EncodedStreams(u64 transform_id)
    : m_transform_id(transform_id)
    , m_owner_event_loop(Core::EventLoop::current_weak())
{
}

EncodedStreams::~EncodedStreams() = default;

void EncodedStreams::detach()
{
    if (auto entry = encoded_streams_on_main_thread().take(m_transform_id); entry.has_value() && entry->transformer)
        entry->transformer->set_write_encoded_data_algorithm(nullptr);
    MutexLocker locker(m_mutex);
    m_audio_sink = nullptr;
}

void EncodedStreams::set_on_frame_written(Function<void(EncodedFrame)> callback)
{
    if (auto entry = encoded_streams_on_main_thread().get(m_transform_id); entry.has_value())
        entry->on_frame_written = move(callback);
}

bool EncodedStreams::has_frame_written_callback() const
{
    auto entry = encoded_streams_on_main_thread().get(m_transform_id);
    return entry.has_value() && entry->on_frame_written;
}

void EncodedStreams::rtc_transform_encoded_frame(u64, EncodedFrame frame)
{
    m_owner_event_loop->deferred_invoke([self = NonnullRefPtr { *this }, frame = move(frame)]() mutable {
        self->enqueue_on_main_thread(frame);
    });
}

void EncodedStreams::enqueue_on_main_thread(EncodedFrame const& frame)
{
    auto entry = encoded_streams_on_main_thread().get(m_transform_id);
    if (!entry.has_value() || !entry->settings_object || !entry->transformer)
        return;
    HTML::TemporaryExecutionContext context(*entry->settings_object, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes);
    if (!entry->transformer->enqueue_encoded_frame(frame))
        dbgln_if(WEBRTC_DEBUG, "EncodedStreams: enqueue failed for id={}", m_transform_id);
}

void EncodedStreams::rtc_transform_give_audio_to(u64, NonnullRefPtr<TransformedAudioSink> sink)
{
    MutexLocker locker(m_mutex);
    m_audio_sink = move(sink);
}

void EncodedStreams::did_write_frame(EncodedFrame frame)
{
    RefPtr<TransformedAudioSink> audio_sink;
    {
        MutexLocker locker(m_mutex);
        audio_sink = m_audio_sink;
    }
    if (audio_sink) {
        audio_sink->take_transformed_frame(m_transform_id, frame);
        return;
    }
    auto entry = encoded_streams_on_main_thread().get(m_transform_id);
    if (entry.has_value() && entry->on_frame_written)
        entry->on_frame_written(move(frame));
}

u64 FrameTransform::transform_id() const
{
    return m_transform.visit([](auto const& transform) { return transform->transform_id(); });
}

RefPtr<HTML::DedicatedWorkerThreadLink> FrameTransform::worker_thread_link() const
{
    return m_transform.visit(
        [](GC::Ref<RTCRtpScriptTransform> const& transform) { return transform->worker_thread_link(); },
        [](NonnullRefPtr<EncodedStreams> const& streams) -> RefPtr<HTML::DedicatedWorkerThreadLink> { return streams; });
}

void FrameTransform::enqueue_encoded_frame(EncodedFrame frame)
{
    m_transform.visit(
        [&](GC::Ref<RTCRtpScriptTransform> const& transform) { transform->enqueue_encoded_frame(move(frame)); },
        [&](NonnullRefPtr<EncodedStreams> const& streams) { streams->rtc_transform_encoded_frame(streams->transform_id(), move(frame)); });
}

void FrameTransform::set_on_frame_written(Function<void(EncodedFrame)> callback)
{
    m_transform.visit([&](auto const& transform) { transform->set_on_frame_written(move(callback)); });
}

bool FrameTransform::has_frame_written_callback() const
{
    return m_transform.visit([](auto const& transform) { return transform->has_frame_written_callback(); });
}

// Called by Bindings/Rust/src/web_rtc/encoded_streams.rs.
extern "C" {
EncodedStreams* web_rtc_encoded_streams_create(HTML::EnvironmentSettingsObject&, RTCRtpScriptTransformer&);
void web_rtc_encoded_streams_release(EncodedStreams*);
}

EncodedStreams* web_rtc_encoded_streams_create(HTML::EnvironmentSettingsObject& settings_object, RTCRtpScriptTransformer& transformer)
{
    return &EncodedStreams::create(settings_object, transformer).leak_ref();
}

void web_rtc_encoded_streams_release(EncodedStreams* streams)
{
    streams->detach();
    streams->unref();
}

}
