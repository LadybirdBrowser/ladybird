/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <LibAudio/RecordStream.h>
#include <LibAudio/SampleSpecification.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaCapture {

GC_DEFINE_ALLOCATOR(TrackMedia);

static constexpr size_t MAXIMUM_KEPT_VIDEO_FRAMES = 120;
static constexpr size_t MAXIMUM_KEPT_VIDEO_BYTES = 8 * MiB;

// A single make-up gain point for audio delivered by this track's source.
// FIXME: This is where the autoGainControl constraint belongs once constraint processing can
//        negotiate it; until then the track source applies unity gain.
static constexpr float TRACK_SOURCE_GAIN = 1.0f;

void AudioFrameFanout::add_clone(NonnullRefPtr<AudioFrameFanout> clone)
{
    MutexLocker locker(m_mutex);
    m_clones.append(move(clone));
}

void AudioFrameFanout::remove_clone(AudioFrameFanout const& clone)
{
    MutexLocker locker(m_mutex);
    m_clones.remove_first_matching([&](auto const& entry) { return entry.ptr() == &clone; });
}

void AudioFrameFanout::add_sink(NonnullRefPtr<AudioFrameSink> sink)
{
    MutexLocker locker(m_mutex);
    m_sinks.append(move(sink));
}

void AudioFrameFanout::remove_sink(AudioFrameSink const& sink)
{
    sink.deactivate();
    MutexLocker locker(m_mutex);
    m_sinks.remove_first_matching([&](auto const& existing) { return existing.ptr() == &sink; });
}

void AudioFrameFanout::deliver(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)
{
    if (frame_count == 0 || channel_count == 0)
        return;

    // Snapshot the sinks so a slow consumer never holds up add/remove on other threads.
    Vector<NonnullRefPtr<AudioFrameFanout>> clones;
    Vector<NonnullRefPtr<AudioFrameSink>> sinks;
    {
        MutexLocker locker(m_mutex);
        clones = m_clones;
        sinks = m_sinks;
    }
    for (auto& clone : clones)
        clone->deliver(samples, frame_count, channel_count, sample_rate, captured_at);
    if (sinks.is_empty())
        return;

    auto sample_count = frame_count * channel_count;
    if (is_silenced()) {
        // A muted or disabled track delivers silence in the same shape as the live signal,
        // so consumers keep observing the track's timing and format.
        // https://w3c.github.io/mediacapture-main/#dfn-enabled
        m_scratch.resize(sample_count);
        m_scratch.span().fill(0.f);
        samples = m_scratch.data();
    } else if constexpr (TRACK_SOURCE_GAIN != 1.0f) {
        m_scratch.resize(sample_count);
        for (size_t sample_index = 0; sample_index < sample_count; ++sample_index)
            m_scratch[sample_index] = samples[sample_index] * TRACK_SOURCE_GAIN;
        samples = m_scratch.data();
    }

    // AudioBlock consumers accept at most 1024 frames per delivery.
    for (size_t offset = 0; offset < frame_count; offset += 1024) {
        auto frames = min(static_cast<size_t>(1024), frame_count - offset);
        auto chunk_captured_at = captured_at + AK::Duration::from_time_units(static_cast<i64>(offset), 1, sample_rate);
        for (auto const& sink : sinks)
            sink->deliver(samples + offset * channel_count, frames, channel_count, sample_rate, chunk_captured_at);
    }
}

GC::Ref<TrackMedia> TrackMedia::create()
{
    return GC::Heap::the().allocate<TrackMedia>();
}

TrackMedia::TrackMedia()
    : m_audio_fanout(adopt_ref(*new AudioFrameFanout))
{
}

TrackMedia::~TrackMedia() = default;

void TrackMedia::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_track);
    visitor.visit(m_audio_original);
}

void TrackMedia::notify_video_sinks_of_output_change()
{
    if (m_video_picture_source) {
        if (m_track->output_is_disabled())
            m_video_encoders.clear();
        else
            ensure_video_encoders();
    }
    // A sink may remove itself, or add another, while it hears of the change.
    auto sinks = m_video_sinks;
    for (auto const& sink : sinks) {
        if (sink->on_output_change)
            sink->on_output_change();
    }
}

bool TrackMedia::source_muted() const
{
    if (m_encoded_video_source)
        return m_encoded_video_source->muted();
    auto const& original = m_audio_original ? *m_audio_original : *this;
    if (original.m_audio_source_muted.has_value())
        return original.m_audio_source_muted.value();
    return m_track->muted();
}

void TrackMedia::leave_source()
{
    // NB: Every track of a device holds a stream of it, and the process keeps the device's capture open while any does.
    stop_audio_capture();
    if (auto original = exchange(m_audio_original, nullptr)) {
        original->m_audio_fanout->remove_clone(*m_audio_fanout);
        original->m_audio_clones.remove_all_matching([&](auto const& clone) { return !clone || clone.ptr().ptr() == this; });
    }
    m_video_encoders.clear();
    forget_kept_video_frames();
    if (auto source = move(m_video_picture_source)) {
        for (auto& sink : m_video_sinks)
            sink->picture_subscription.unsubscribe();
        source->remove_track(*m_track);
    }
    if (auto source = move(m_encoded_video_source))
        source->remove_track(*m_track);
}

void TrackMedia::run_ended_callbacks()
{
    // NB: A track ends only once, so its callbacks are let go of as they are called.
    for (auto& [_, callback] : exchange(m_ended_callbacks, {}))
        callback();
}

TrackMedia::EndedCallbackId TrackMedia::add_ended_callback(Function<void()> callback)
{
    auto id = m_next_ended_callback_id++;
    m_ended_callbacks.set(id, move(callback));
    return id;
}

void TrackMedia::remove_ended_callback(EndedCallbackId id)
{
    m_ended_callbacks.remove(id);
}

void TrackMedia::share_source_with_clone(TrackMedia& clone)
{
    auto clone_is_live = clone.m_track->track_ready_state() == MediaStreamTrackState::Live;
    clone.m_capture_device_kind = m_capture_device_kind;
    clone.m_platform_device_id = m_platform_device_id;

    // NB: The tracks of a microphone or a camera end when the permission is taken away, and those of a display when
    //     their document unloads; the clone of such a track ends with it.
    if (auto media_devices = m_media_devices.ptr()) {
        media_devices->track_was_cloned(*clone.m_track);
        clone.m_media_devices = m_media_devices;
    }
    if (clone_is_live && m_capture_device_kind == CaptureDeviceKind::Microphone)
        clone.start_audio_capture();
    else if (clone_is_live && m_track->is_audio()) {
        auto& original = m_audio_original ? *m_audio_original : *this;
        clone.m_audio_original = original;
        original.m_audio_clones.append(clone);
        original.m_audio_fanout->add_clone(clone.m_audio_fanout);
    }
    // NB: The clone shows the source's latest picture without waiting for a new one.
    if (clone_is_live && m_video_picture_source)
        clone.set_video_picture_source(*m_video_picture_source);
    // NB: The clone of a track whose source gives encoded frames starts from that source's next key frame, which its
    //     sinks ask for as they are added.
    if (clone_is_live && m_encoded_video_source)
        clone.set_encoded_video_source(*m_encoded_video_source);
}

void TrackMedia::set_media_devices(MediaDevices& media_devices, CaptureDeviceKind capture_device_kind, Optional<Utf16String> platform_device_id)
{
    m_capture_device_kind = capture_device_kind;
    m_platform_device_id = move(platform_device_id);
    m_media_devices = media_devices;
}

void TrackMedia::set_audio_source_muted(bool muted)
{
    m_audio_source_muted = muted;
    if (m_track->track_ready_state() == MediaStreamTrackState::Live)
        m_track->set_muted(muted);
    auto clones = m_audio_clones;
    for (auto const& clone : clones) {
        if (clone && clone->m_audio_original)
            clone->m_track->set_muted(muted);
    }
}

NonnullRefPtr<AudioTrackSource> TrackMedia::audio_source()
{
    if (auto source = m_audio_source.strong_ref())
        return source.release_nonnull();
    auto source = adopt_ref(*new AudioTrackSource(m_audio_fanout));
    m_audio_source = source->make_weak_ptr();
    return source;
}

void TrackMedia::add_audio_sink(NonnullRefPtr<AudioFrameSink> sink)
{
    m_audio_fanout->add_sink(move(sink));
}

void TrackMedia::remove_audio_sink(AudioFrameSink const& sink)
{
    m_audio_fanout->remove_sink(sink);
}

void TrackMedia::deliver_audio_frames(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)
{
    m_audio_fanout->deliver(samples, frame_count, channel_count, sample_rate, captured_at);
}

void TrackMedia::add_video_sink(NonnullRefPtr<VideoFrameSink> sink)
{
    remove_detached_video_sinks();
    sink->needs_key_frame = true;
    m_video_sinks.append(sink);
    if (m_video_picture_source && sink->picture_subscription.on_subscribe) {
        sink->picture_subscription.subscribe(*m_video_picture_source);
        return;
    }

    auto is_rendering = !m_track->muted() && m_track->track_ready_state() == MediaStreamTrackState::Live;
    if (!is_rendering || m_video_frames_since_key_frame.is_empty()) {
        request_video_key_frame();
        return;
    }
    sink->needs_key_frame = false;
    auto const kept_frames = m_video_frames_since_key_frame;
    for (size_t i = 0; i < kept_frames.size() && sink->on_frame; i++) {
        auto const& frame = kept_frames[i];
        sink->on_frame({ .codec_id = frame.codec_id, .is_key_frame = i == 0, .captured_at = frame.captured_at, .data = frame.data.bytes() });
    }
}

void TrackMedia::remove_video_sink(VideoFrameSink const& sink)
{
    m_video_sinks.remove_first_matching([&](auto const& existing) { return existing.ptr() == &sink; });
    stop_unwanted_video_encoders();
}

// A sink's owner may have been collected without removing it, which leaves it with nowhere to send its frames.
void TrackMedia::remove_detached_video_sinks()
{
    if (m_video_sinks.remove_all_matching([](auto const& sink) { return !sink->on_frame; }))
        stop_unwanted_video_encoders();
}

static Media::CodecID codec_for(VideoFrameSink const& sink)
{
    return sink.codec.value_or(VideoTrackEncoder::supported_codecs().first());
}

bool TrackMedia::encodes_for(VideoFrameSink const& sink, Media::CodecID codec) const
{
    return !sink.picture_subscription.on_subscribe && codec_for(sink) == codec;
}

void TrackMedia::deliver_video_frame(EncodedVideoFrame const& frame)
{
    remove_detached_video_sinks();
    auto is_rendering = !m_track->muted() && m_track->track_ready_state() == MediaStreamTrackState::Live;
    keep_video_frame_for_new_sinks(frame, is_rendering);
    if (give_video_frame_to_sinks(frame, is_rendering, {}))
        request_video_key_frame();
}

void TrackMedia::keep_video_frame_for_new_sinks(EncodedVideoFrame const& frame, bool is_rendering)
{
    if (frame.is_key_frame || !is_rendering)
        forget_kept_video_frames();
    if (!is_rendering || (!frame.is_key_frame && m_video_frames_since_key_frame.is_empty()))
        return;
    if (m_video_frames_since_key_frame.size() >= MAXIMUM_KEPT_VIDEO_FRAMES || m_video_byte_count_since_key_frame + frame.data.size() > MAXIMUM_KEPT_VIDEO_BYTES) {
        forget_kept_video_frames();
        return;
    }
    auto data = ByteBuffer::copy(frame.data);
    if (data.is_error()) {
        forget_kept_video_frames();
        return;
    }
    m_video_frames_since_key_frame.append({ .codec_id = frame.codec_id, .captured_at = frame.captured_at, .data = data.release_value() });
    m_video_byte_count_since_key_frame += frame.data.size();
}

void TrackMedia::forget_kept_video_frames()
{
    m_video_frames_since_key_frame.clear();
    m_video_byte_count_since_key_frame = 0;
}

bool TrackMedia::give_video_frame_to_sinks(EncodedVideoFrame const& frame, bool is_rendering, Optional<Media::CodecID> codec_of_sinks)
{
    auto key_frame_is_needed = false;
    // A sink may remove itself, or add another, while it is given the frame.
    auto sinks = m_video_sinks;
    for (auto const& sink : sinks) {
        if (codec_of_sinks.has_value() && !encodes_for(sink, codec_of_sinks.value()))
            continue;
        if (!is_rendering) {
            sink->needs_key_frame = true;
            continue;
        }
        if (sink->needs_key_frame && !frame.is_key_frame) {
            key_frame_is_needed = true;
            continue;
        }
        sink->needs_key_frame = false;
        if (sink->on_frame)
            sink->on_frame(frame);
    }
    return key_frame_is_needed;
}

void TrackMedia::request_video_key_frame()
{
    if (m_video_picture_source) {
        for (auto& [_, encoder] : m_video_encoders)
            encoder->request_key_frame();
        ensure_video_encoders();
        return;
    }
    if (m_encoded_video_source)
        m_encoded_video_source->request_key_frame();
}

void TrackMedia::set_encoded_video_source(NonnullRefPtr<EncodedVideoSource> source)
{
    VERIFY(m_track->is_video());
    VERIFY(!m_video_picture_source);
    if (m_encoded_video_source == source)
        return;
    if (auto previous_source = move(m_encoded_video_source))
        previous_source->remove_track(*m_track);
    forget_kept_video_frames();
    m_encoded_video_source = source;
    source->add_track(*m_track);
}

void TrackMedia::set_video_picture_source(NonnullRefPtr<VideoPictureSource> source)
{
    VERIFY(m_track->is_video());
    VERIFY(!m_video_picture_source);
    m_video_picture_source = source;
    source->add_track(*m_track);
}

Optional<Gfx::IntSize> TrackMedia::video_picture_size() const
{
    if (!m_video_picture_source)
        return {};
    return m_video_picture_source->picture_size();
}

// A sender takes a track's video encoded, and says which codec it sends.
// FIXME: A sender should encode for itself, at the bitrate that was negotiated for it and that the network allows.
void TrackMedia::ensure_video_encoders()
{
    remove_detached_video_sinks();
    if (!m_video_picture_source || m_track->output_is_disabled() || m_track->track_ready_state() != MediaStreamTrackState::Live)
        return;
    for (auto const& sink : m_video_sinks) {
        auto codec = codec_for(sink);
        if (sink->picture_subscription.on_subscribe || m_video_encoders.contains(codec))
            continue;
        m_video_encoders.set(codec, VideoTrackEncoder::create(codec, *m_video_picture_source, [weak_self = GC::Weak { *this }](Media::CodecID codec_id, bool is_key_frame, MonotonicTime captured_at, ReadonlyBytes data) {
            if (auto self = weak_self.ptr())
                self->deliver_encoded_video_picture({ .codec_id = codec_id, .is_key_frame = is_key_frame, .captured_at = captured_at, .data = data });
        }));
    }
}

void TrackMedia::deliver_encoded_video_picture(EncodedVideoFrame const& frame)
{
    remove_detached_video_sinks();
    auto is_rendering = m_track->track_ready_state() == MediaStreamTrackState::Live;
    if (!give_video_frame_to_sinks(frame, is_rendering, frame.codec_id))
        return;
    if (auto encoder = m_video_encoders.get(frame.codec_id); encoder.has_value())
        (*encoder)->request_key_frame();
}

void TrackMedia::stop_unwanted_video_encoders()
{
    m_video_encoders.remove_all_matching([&](auto codec, auto const&) {
        return !m_video_sinks.contains([&](auto const& sink) { return encodes_for(sink, codec); });
    });
}

void TrackMedia::start_audio_capture(GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started)
{
    if (m_audio_capture_stream || m_audio_capture_start_pending)
        return;

    // A device-backed track is tied to the mediaDevices that made it, and captures for its window's page. Another realm
    // can keep the track once that window is gone, as after its iframe is removed, and then it has no page to capture for.
    auto media_devices = m_media_devices.ptr();
    if (!media_devices) {
        if (on_started)
            on_started->function()(Error::from_errno(EIO));
        else
            m_track->stop();
        return;
    }

    m_audio_capture_start_pending = true;
    auto capture_request_id = ++m_audio_capture_request_id;

    ByteString device_id_string;
    if (auto id = device_id(); id.has_value())
        device_id_string = id->to_byte_string();

    auto stream_promise = media_devices->window().page().client().create_audio_record_stream(device_id_string,
        [fanout = m_audio_fanout](ReadonlyBytes data, Audio::SampleSpecification const& stream_specification, MonotonicTime captured_at) {
            // Runs on the audio backend's capture thread. Only the ref-counted fan-out is
            // captured here: the GC may reap this object while a callback is in flight, so the
            // callback must never reference it.
            auto channel_count = stream_specification.channel_count();
            if (channel_count == 0)
                return;
            // RecordStream fragments contain complete interleaved stream frames.
            auto bytes_per_frame = sizeof(float) * channel_count;
            if (data.size() % bytes_per_frame != 0) {
                dbgln("TrackMedia: Dropping unaligned audio capture fragment ({} bytes for {} channels)", data.size(), channel_count);
                return;
            }
            auto frame_count = data.size() / bytes_per_frame;
            if (frame_count == 0)
                return;
            fanout->deliver(reinterpret_cast<float const*>(data.data()), frame_count, channel_count, stream_specification.sample_rate(), captured_at);
        });
    // The promise's callbacks don't keep the track alive, so a track nothing else holds can be collected while its
    // capture start is pending, and then there's nothing left to start.
    stream_promise->when_resolved([weak_self = GC::Weak { *this }, capture_request_id, on_started = GC::Root(on_started)](NonnullRefPtr<Audio::RecordStream>& stream) {
        auto self = weak_self.ptr();
        if (!self || self->m_audio_capture_request_id != capture_request_id)
            return;
        self->m_audio_capture_start_pending = false;
        if (self->m_track->track_ready_state() != MediaStreamTrackState::Live)
            return;
        self->m_audio_capture_stream = stream;
        // The backend behind the stream is gone for good; a fresh stream picks the capture up again.
        stream->on_capture_lost = [weak_self = GC::Weak { *self }, capture_request_id] {
            auto self = weak_self.ptr();
            if (!self || self->m_audio_capture_request_id != capture_request_id)
                return;
            self->m_audio_capture_stream = nullptr;
            self->start_audio_capture();
        };
        stream->on_capture_revoked = [weak_self = GC::Weak { *self }, capture_request_id] {
            auto self = weak_self.ptr();
            if (!self || self->m_audio_capture_request_id != capture_request_id)
                return;
            self->audio_source_ended();
        };
        if (on_started)
            on_started->function()({});
    });
    stream_promise->when_rejected([weak_self = GC::Weak { *this }, capture_request_id, on_started = GC::Root(on_started)](Error& error) {
        auto self = weak_self.ptr();
        if (!self || self->m_audio_capture_request_id != capture_request_id)
            return;
        self->m_audio_capture_start_pending = false;
        if (on_started) {
            on_started->function()(Error::copy(error));
            return;
        }
        // A device the track can't capture from again has permanently ended production of live samples.
        self->audio_source_ended();
    });
}

void TrackMedia::audio_source_ended()
{
    if (auto media_devices = m_media_devices.ptr())
        media_devices->track_source_ended(*m_track);
}

void TrackMedia::video_source_ended()
{
    m_video_encoders.clear();
    // A track that some MediaDevices made ends in a task, with its ended event; any other has nobody to tell.
    if (auto media_devices = m_media_devices.ptr())
        media_devices->track_source_ended(*m_track);
    else
        m_track->end();
}

void TrackMedia::stop_audio_capture()
{
    m_audio_capture_start_pending = false;
    ++m_audio_capture_request_id;
    m_audio_capture_stream = nullptr;
}

void TrackMedia::finalize()
{
    Base::finalize();

    // Tearing the capture stream down here cannot race a capture callback into freed memory:
    // the callback only references the atomically ref-counted fan-out, never this GC-managed
    // object.
    leave_source();
}

extern "C" {

// Called by Bindings/Rust/src/media_capture/media_stream_track.rs.
TrackMedia* web_track_media_create();
void web_track_media_set_track(TrackMedia*, MediaStreamTrack*);
void web_track_media_set_silenced(TrackMedia*, bool silenced);
void web_track_media_notify_video_sinks_of_output_change(TrackMedia*);
bool web_track_media_source_muted(TrackMedia const*);
void web_track_media_leave_source(TrackMedia*);
void web_track_media_run_ended_callbacks(TrackMedia*);
void web_track_media_share_source_with_clone(TrackMedia*, TrackMedia* clone);

TrackMedia* web_track_media_create()
{
    return TrackMedia::create().ptr();
}

void web_track_media_set_track(TrackMedia* media, MediaStreamTrack* track)
{
    media->set_track(*track);
}

void web_track_media_set_silenced(TrackMedia* media, bool silenced)
{
    media->set_silenced(silenced);
}

void web_track_media_notify_video_sinks_of_output_change(TrackMedia* media)
{
    media->notify_video_sinks_of_output_change();
}

bool web_track_media_source_muted(TrackMedia const* media)
{
    return media->source_muted();
}

void web_track_media_leave_source(TrackMedia* media)
{
    media->leave_source();
}

void web_track_media_run_ended_callbacks(TrackMedia* media)
{
    media->run_ended_callbacks();
}

void web_track_media_share_source_with_clone(TrackMedia* media, TrackMedia* clone)
{
    media->share_source_with_clone(*clone);
}
}

// The context of callbacks into Rust, destroyed with the last of them.
struct RustCallbackContext : public RefCounted<RustCallbackContext> {
    RustCallbackContext(void* context, void (*destroy)(void*))
        : context(context)
        , destroy(destroy)
    {
    }
    ~RustCallbackContext() { destroy(context); }

    void* context;
    void (*destroy)(void*);
};

extern "C" {

// Called by Bindings/Rust/src/html/media_stream_playback.rs.
u64 web_track_media_add_ended_callback(TrackMedia*, void* context, void (*callback)(void*), void (*destroy)(void*));
void web_track_media_remove_ended_callback(TrackMedia*, u64 id);
void web_track_media_request_video_key_frame(TrackMedia*);
AudioTrackSource::Subscription* web_track_media_subscribe_to_audio_source(TrackMedia*, void* context, void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLiveAudioSource const*), void (*destroy)(void*));
void web_audio_track_source_unsubscribe(AudioTrackSource::Subscription*);
VideoFrameSink* web_video_frame_sink_create(void* context, void (*on_frame)(void*, Media::CodecID, bool is_key_frame, i64 captured_at_in_nanoseconds, ReadonlyBytes), void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLivePictureSource const*), void (*on_output_change)(void*), void (*destroy)(void*));
void web_video_frame_sink_switch_off(VideoFrameSink*);
void web_video_frame_sink_release(VideoFrameSink*);
void web_track_media_add_video_sink(TrackMedia*, VideoFrameSink*);
void web_track_media_remove_video_sink(TrackMedia*, VideoFrameSink*);

u64 web_track_media_add_ended_callback(TrackMedia* media, void* context, void (*callback)(void*), void (*destroy)(void*))
{
    return media->add_ended_callback([context = adopt_ref(*new RustCallbackContext(context, destroy)), callback] {
        callback(context->context);
    });
}

void web_track_media_remove_ended_callback(TrackMedia* media, u64 id)
{
    media->remove_ended_callback(id);
}

void web_track_media_request_video_key_frame(TrackMedia* media)
{
    media->request_video_key_frame();
}

AudioTrackSource::Subscription* web_track_media_subscribe_to_audio_source(TrackMedia* media, void* context, void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLiveAudioSource const*), void (*destroy)(void*))
{
    return new AudioTrackSource::Subscription(*media->audio_source(), [context = adopt_ref(*new RustCallbackContext(context, destroy)), on_subscribe](MediaClient::RemoteLiveAudioSource const& source) {
        on_subscribe(context->context, &source.rust_source());
    });
}

void web_audio_track_source_unsubscribe(AudioTrackSource::Subscription* subscription)
{
    delete subscription;
}

VideoFrameSink* web_video_frame_sink_create(void* context, void (*on_frame)(void*, Media::CodecID, bool is_key_frame, i64 captured_at_in_nanoseconds, ReadonlyBytes), void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLivePictureSource const*), void (*on_output_change)(void*), void (*destroy)(void*))
{
    auto callback_context = adopt_ref(*new RustCallbackContext(context, destroy));
    auto sink = adopt_ref(*new VideoFrameSink);
    sink->on_frame = [callback_context, on_frame](EncodedVideoFrame const& frame) {
        on_frame(callback_context->context, frame.codec_id, frame.is_key_frame, frame.captured_at.nanoseconds(), frame.data);
    };
    sink->picture_subscription.on_subscribe = [callback_context, on_subscribe](MediaClient::RemoteLivePictureSource const& source) {
        on_subscribe(callback_context->context, &source.rust_source());
    };
    sink->on_output_change = [callback_context, on_output_change] {
        on_output_change(callback_context->context);
    };
    return &sink.leak_ref();
}

void web_video_frame_sink_switch_off(VideoFrameSink* sink)
{
    sink->on_frame = nullptr;
    sink->picture_subscription.unsubscribe();
    sink->picture_subscription.on_subscribe = nullptr;
    sink->on_output_change = nullptr;
}

void web_video_frame_sink_release(VideoFrameSink* sink)
{
    sink->unref();
}

void web_track_media_add_video_sink(TrackMedia* media, VideoFrameSink* sink)
{
    media->add_video_sink(*sink);
}

void web_track_media_remove_video_sink(TrackMedia* media, VideoFrameSink* sink)
{
    media->remove_video_sink(*sink);
}
}

}

// Declared in Bindings/Rust/src/web_audio/media_stream_audio_destination_node.rs.
extern "C" void web_media_capture_deliver_audio_frames(Web::MediaCapture::MediaStreamTrack& track, ReadonlySpan<float> interleaved_samples, u8 channel_count, u32 sample_rate, i64 captured_at_ns);
void web_media_capture_deliver_audio_frames(Web::MediaCapture::MediaStreamTrack& track, ReadonlySpan<float> interleaved_samples, u8 channel_count, u32 sample_rate, i64 captured_at_ns)
{
    track.media().deliver_audio_frames(interleaved_samples.data(), interleaved_samples.size() / channel_count, channel_count, sample_rate, MonotonicTime {} + AK::Duration::from_nanoseconds(captured_at_ns));
}
