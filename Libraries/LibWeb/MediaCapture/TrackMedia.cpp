/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/ByteString.h>
#include <LibAudio/RecordStream.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/EncodedVideoSource.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaCapture {

GC_DEFINE_ALLOCATOR(TrackMedia);

static constexpr auto VIDEO_REFRESH_INTERVAL = AK::Duration::from_seconds(1);

// A single make-up gain point for audio delivered by this track's source.
// FIXME: This is where the autoGainControl constraint belongs once constraint processing can
//        negotiate it; until then the track source applies unity gain.
static constexpr float TRACK_SOURCE_GAIN = 1.0f;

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
    Vector<NonnullRefPtr<AudioFrameSink>> sinks;
    {
        MutexLocker locker(m_mutex);
        sinks = m_sinks;
    }
    if (sinks.is_empty())
        return;

    auto sample_count = frame_count * channel_count;
    if (m_silenced.load(AK::MemoryOrder::memory_order_relaxed)) {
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
}

void TrackMedia::notify_video_sinks_of_output_change()
{
    // A sink may remove itself, or add another, while it hears of the change.
    auto sinks = m_video_sinks;
    for (auto const& sink : sinks) {
        if (sink->on_output_change)
            sink->on_output_change();
    }
    // NB: A sink hears that the track is enabled before it is given the pictures that this lets through.
    give_latest_video_picture_to_sinks();
}

// Whenever a MediaStreamTrack is muted or disabled (or both) the consumer gets zero-information-content, which means
// silence for audio and black frames for video.
// https://w3c.github.io/mediacapture-main/#life-cycle-and-media-flow
// NB: Like other browsers, the sinks of a muted track that is enabled keep what they were last given.
void TrackMedia::video_enabled_state_changed()
{
    // NB: While the track is disabled, its sinks make their own black frames. A source of pictures isn't encoded until
    //     the track is enabled again, which starts its sinks over from a key frame, and the sinks that take pictures
    //     are given the latest once they hear of the change. A source of encoded frames goes on giving them, which
    //     tells the sinks the size of its pictures.
    if (m_video_picture_source) {
        stop_video_encoders();
        encode_last_video_picture();
        want_latest_video_picture_in_sinks();
    }
}

void TrackMedia::leave_source()
{
    // NB: Every track of a device holds a stream of it, and the process keeps the device's capture open while any does.
    stop_audio_capture();
    stop_video_encoders();
    if (auto source = move(m_video_picture_source))
        source->remove_track(*m_track);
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
    clone.m_platform_device_id = m_platform_device_id;

    // NB: The tracks of a microphone or a camera end when the permission is taken away; the clone of such a track ends
    //     with it.
    if (auto media_devices = m_media_devices.ptr()) {
        media_devices->track_was_cloned({}, *clone.m_track);
        clone.m_media_devices = m_media_devices;
    }
    if (clone_is_live && m_track->is_audio() && m_platform_device_id.has_value())
        clone.start_audio_capture();
    // NB: The clone shows the source's latest picture without waiting for a new one.
    if (clone_is_live && m_video_picture_source)
        clone.set_video_picture_source(*m_video_picture_source);
    // NB: The clone of a track whose source gives encoded frames starts from that source's next key frame, which its
    //     sinks ask for as they are added.
    if (clone_is_live && m_encoded_video_source)
        clone.set_encoded_video_source(*m_encoded_video_source);
}

void TrackMedia::set_media_devices(Badge<MediaDevices>, MediaDevices& media_devices, Utf16String platform_device_id)
{
    m_platform_device_id = move(platform_device_id);
    m_media_devices = media_devices;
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
    sink->needs_key_frame = true;
    m_video_sinks.append(sink);
    if (lends_pictures_to(*sink)) {
        // NB: The source may not have another picture for a while: a canvas has one when it is next drawn to.
        sink->wants_picture = true;
        give_latest_video_picture_to_sinks();
        return;
    }
    request_video_key_frame();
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

// A sink that takes pictures is given the source's latest as it is, unless the sink says that it can't take that one.
bool TrackMedia::lends_pictures_to(VideoFrameSink const& sink) const
{
    if (!m_video_picture_source || !sink.takes_picture)
        return false;
    auto const& picture = m_video_picture_source->latest_frame();
    return !picture.has_value() || sink.takes_picture(*picture);
}

bool TrackMedia::encodes_for(VideoFrameSink const& sink, Media::CodecID codec) const
{
    return !lends_pictures_to(sink) && codec_for(sink) == codec;
}

void TrackMedia::deliver_video_frame(EncodedVideoFrame const& frame)
{
    remove_detached_video_sinks();
    auto is_rendering = !m_track->muted() && m_track->track_ready_state() == MediaStreamTrackState::Live;
    if (give_video_frame_to_sinks(frame, is_rendering, {}))
        request_video_key_frame();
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
        // The source may not have another picture for a while: a canvas has one when it is next drawn to.
        encode_last_video_picture();
        want_latest_video_picture_in_sinks();
        give_latest_video_picture_to_sinks();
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
    auto const& frame = m_video_picture_source->latest_frame();
    if (!frame.has_value())
        return {};
    return frame->size();
}

void TrackMedia::source_delivered_video_picture(MonotonicTime captured_at, bool size_changed)
{
    if (m_track->track_ready_state() != MediaStreamTrackState::Live)
        return;
    // The sinks of a disabled track are given no pictures, so they hear of their size this way.
    if (!m_track->enabled() && size_changed)
        notify_video_sinks_of_output_change();
    m_last_video_picture_time = MonotonicTime::now();
    // NB: A sink can take this picture as it is and the one before it encoded.
    stop_unwanted_video_encoders();
    want_latest_video_picture_in_sinks();
    give_latest_video_picture_to_sinks(captured_at);
    encode_last_video_picture(captured_at);
}

void TrackMedia::want_latest_video_picture_in_sinks()
{
    for (auto const& sink : m_video_sinks) {
        if (sink->takes_picture)
            sink->wants_picture = true;
    }
}

// An element plays a track's pictures through a pipeline in another process, which copies each picture out of the
// memory that it is in. Until then, the sink holds the frame, and the source lends no other frame to the sinks of its
// tracks, so that they hold one frame between them.
void TrackMedia::give_latest_video_picture_to_sinks(Optional<MonotonicTime> captured_at)
{
    if (!m_video_picture_source || m_track->track_ready_state() != MediaStreamTrackState::Live || m_track->output_is_disabled())
        return;
    auto source = NonnullRefPtr { *m_video_picture_source };
    auto const& picture = source->latest_frame();
    if (!picture.has_value())
        return;
    auto stamp = captured_at.value_or(MonotonicTime::now());
    // A sink may remove itself, or add another, while it is given the picture.
    auto sinks = m_video_sinks;
    for (auto const& sink : sinks) {
        if (!lends_pictures_to(sink) || !sink->on_picture || !sink->wants_picture || sink->holds_picture)
            continue;
        if (!source->may_lend_latest_frame())
            break;
        sink->wants_picture = false;
        sink->holds_picture = true;
        // NB: A picture that the sink takes encoded later starts it over from a key frame.
        sink->needs_key_frame = true;
        source->did_lend_latest_frame();
        sink->on_picture(*picture, stamp, [sink, source] {
            sink->holds_picture = false;
            source->lent_frame_returned();
        });
        start_video_refresh();
    }
}

// A sender takes a track's video encoded, and says which codec it sends.
// FIXME: A sender should encode for itself, at the bitrate that was negotiated for it and that the network allows.
void TrackMedia::encode_last_video_picture(Optional<MonotonicTime> captured_at)
{
    remove_detached_video_sinks();
    if (!m_video_picture_source || all_of(m_video_sinks, [&](auto const& sink) { return lends_pictures_to(sink); }))
        return;
    auto const& picture = m_video_picture_source->latest_frame();
    if (!picture.has_value())
        return;
    // The sinks of a disabled track make their own black frames. A muted track has nothing new to give, so its sinks
    // keep the last picture they were given.
    if (m_track->output_is_disabled()) {
        // NB: Only the source keeps a picture that its tracks don't encode.
        discard_pending_video_frames();
        return;
    }

    auto now = MonotonicTime::now();
    for (auto const& sink : m_video_sinks) {
        auto codec = codec_for(sink);
        if (lends_pictures_to(sink) || m_video_encoders.contains(codec))
            continue;
        m_video_encoders.set(codec, VideoTrackEncoder::create(codec, m_video_picture_source->frame_lending_queue(), [weak_self = GC::Weak { *this }](Media::CodecID codec_id, bool is_key_frame, MonotonicTime captured_at, ByteBuffer data) {
            if (auto self = weak_self.ptr())
                self->deliver_encoded_video_picture({ .codec_id = codec_id, .is_key_frame = is_key_frame, .captured_at = captured_at, .data = data.bytes() });
        }));
    }
    for (auto& [_, encoder] : m_video_encoders)
        encoder->encode(*picture, captured_at.value_or(now));
    start_video_refresh();
}

// Repeats the last picture of an idle source. The receivers of a sender can then distinguish it from a lost stream and
// detect gaps, and an element shows the picture, which its playback holds back as late until it learns what follows.
// NB: A source is idle when it gives no picture. A picture that only some of the sinks are given, such as a new sink,
//     does not put off the next one for the others.
void TrackMedia::start_video_refresh()
{
    if (m_video_refresh_timer)
        return;
    m_video_refresh_timer = Core::Timer::create_repeating(VIDEO_REFRESH_INTERVAL, [weak_self = GC::Weak { *this }] {
        auto self = weak_self.ptr();
        auto now = MonotonicTime::now();
        if (!self || now - self->m_last_video_picture_time < VIDEO_REFRESH_INTERVAL)
            return;
        self->m_last_video_picture_time = now;
        self->want_latest_video_picture_in_sinks();
        self->give_latest_video_picture_to_sinks();
        self->encode_last_video_picture();
    });
    m_video_refresh_timer->start();
}

void TrackMedia::deliver_encoded_video_picture(EncodedVideoFrame const& frame)
{
    auto is_rendering = m_track->track_ready_state() == MediaStreamTrackState::Live;
    if (!give_video_frame_to_sinks(frame, is_rendering, frame.codec_id))
        return;
    // NB: The encoder has the picture this frame was made from, so it isn't given another to make the key frame from
    //     unless the source has stopped giving them; the refresh sees to that.
    if (auto encoder = m_video_encoders.get(frame.codec_id); encoder.has_value())
        (*encoder)->request_key_frame();
}

void TrackMedia::stop_unwanted_video_encoders()
{
    Vector<Media::CodecID> unwanted;
    for (auto& [codec, _] : m_video_encoders) {
        if (!m_video_sinks.contains([&](auto const& sink) { return encodes_for(sink, codec); }))
            unwanted.append(codec);
    }
    for (auto codec : unwanted) {
        if (auto encoder = m_video_encoders.take(codec); encoder.has_value())
            (*encoder)->stop();
    }
    if (m_video_encoders.is_empty() && !m_video_sinks.contains([&](auto const& sink) { return lends_pictures_to(sink); }))
        m_video_refresh_timer = nullptr;
}

void TrackMedia::stop_video_encoders()
{
    m_video_refresh_timer = nullptr;
    for (auto& [_, encoder] : m_video_encoders)
        encoder->stop();
    m_video_encoders.clear();
}

void TrackMedia::discard_pending_video_frames()
{
    for (auto& [_, encoder] : m_video_encoders)
        encoder->discard_pending_frame();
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
        media_devices->track_source_ended({}, *m_track);
}

void TrackMedia::video_source_ended()
{
    discard_pending_video_frames();
    // A track that some MediaDevices made ends in a task, with its ended event; any other has nobody to tell.
    if (auto media_devices = m_media_devices.ptr())
        media_devices->track_source_ended({}, *m_track);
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
void web_track_media_video_enabled_state_changed(TrackMedia*);
void web_track_media_notify_video_sinks_of_output_change(TrackMedia*);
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

void web_track_media_video_enabled_state_changed(TrackMedia* media)
{
    media->video_enabled_state_changed();
}

void web_track_media_notify_video_sinks_of_output_change(TrackMedia* media)
{
    media->notify_video_sinks_of_output_change();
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

}
