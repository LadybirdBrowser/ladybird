/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Forward.h>

namespace Audio {

class RecordStream;

}

namespace Media {

class VideoFrame;

}

namespace Web::MediaCapture {

// Receives interleaved float32 PCM on the producing thread, with the time its first frame was captured at.
// Implementations must hand it off without blocking or touching GC-managed objects.
struct AudioFrameSink final : public AtomicRefCounted<AudioFrameSink> {
    void deliver(float const* samples, size_t frames, u8 channels, u32 rate, MonotonicTime captured_at)
    {
        MutexLocker locker(m_mutex);
        if (on_frames)
            on_frames(samples, frames, channels, rate, captured_at);
    }
    void deactivate() const
    {
        MutexLocker locker(m_mutex);
        on_frames = nullptr;
    }
    mutable Mutex m_mutex;
    mutable Function<void(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)> on_frames;
};

// Atomically ref-counted because backend callbacks may outlive the GC-managed track.
class AudioFrameFanout final : public AtomicRefCounted<AudioFrameFanout> {
public:
    void add_sink(NonnullRefPtr<AudioFrameSink>);
    void remove_sink(AudioFrameSink const&);

    // While a track is muted or disabled it must render silence rather than nothing, so
    // consumers keep observing the track's timing and format.
    // https://w3c.github.io/mediacapture-main/#dfn-enabled
    void set_silenced(bool silenced) { m_silenced.store(silenced, AK::MemoryOrder::memory_order_relaxed); }

    void deliver(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at);

private:
    Mutex m_mutex;
    Vector<NonnullRefPtr<AudioFrameSink>> m_sinks;
    Atomic<bool> m_silenced { false };

    Vector<float> m_scratch;
};

class EncodedVideoSource;
class VideoPictureSource;
class VideoTrackEncoder;

// One frame of a video track, as its source encoded it, or as the track encoded a picture its source gave.
struct EncodedVideoFrame {
    Media::CodecID codec_id { Media::CodecID::Unknown };
    bool is_key_frame { false };
    MonotonicTime captured_at;
    ReadonlyBytes data;
};

// Receives a track's video on the main thread, starting from a key frame and without gaps that would keep the frames
// from being decoded.
struct VideoFrameSink final : public RefCounted<VideoFrameSink> {
    Function<void(EncodedVideoFrame const&)> on_frame;
    // Set before the sink is added to a track, for a sink that takes the pictures of a source that gives pictures as
    // they are, through on_picture. Says whether the sink takes this picture so. The sink takes any other picture
    // encoded, as it takes the frames of a track that carries them as its source encoded them.
    Function<bool(Media::VideoFrame const&)> takes_picture;
    // Called with the latest picture. The sink keeps the frame until what reads its pixels has copied them, and then
    // lets go of it and calls on_released. It is given no other picture until then.
    Function<void(Media::VideoFrame const&, MonotonicTime captured_at, Function<void()> on_released)> on_picture;
    // Set while the frames since the last key frame have not all been delivered.
    bool needs_key_frame { true };
    // The codec the sink takes frames in, from a track that encodes for its sinks; any, if there is none. Set before
    // the sink is added to a track. A track that carries frames as its source encoded them gives every sink those.
    Optional<Media::CodecID> codec;
    // Called when the track's output is enabled or disabled, or it is muted, unmuted or ended, and while the track is
    // disabled, when the size of its source's pictures changes.
    Function<void()> on_output_change;

    // Kept by the track for a sink that takes pictures.
    bool wants_picture { false };
    bool holds_picture { false };
};

// Carries the media of a track from its source to its sinks. The track owns it.
class TrackMedia final : public GC::Cell {
    GC_CELL(TrackMedia, GC::Cell);
    GC_DECLARE_ALLOCATOR(TrackMedia);

public:
    static GC::Ref<TrackMedia> create();

    // Out-of-line: destroying RefPtr<Audio::RecordStream> requires the complete type.
    virtual ~TrackMedia() override;

    void set_track(MediaStreamTrack& track) { m_track = track; }

    using EndedCallbackId = u64;
    EndedCallbackId add_ended_callback(Function<void()>);
    void remove_ended_callback(EndedCallbackId);
    void run_ended_callbacks();

    // A device-backed track captures from its device from here until it ends, whether or not anything consumes it.
    // Without on_started, a device that won't open ends the track.
    void start_audio_capture(GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started = {});

    // Ties a device-backed track to the MediaDevices that made it, which ends the track, and any clone of it, with the
    // permission.
    void set_media_devices(Badge<MediaDevices>, MediaDevices&, Utf16String platform_device_id);
    Optional<Utf16String> const& device_id() const { return m_platform_device_id; }

    // The size of the latest picture from a source that gives pictures, which it does whether or not it is enabled.
    Optional<Gfx::IntSize> video_picture_size() const;

    void set_silenced(bool silenced) { m_audio_fanout->set_silenced(silenced); }
    void add_audio_sink(NonnullRefPtr<AudioFrameSink>);
    void remove_audio_sink(AudioFrameSink const&);

    void deliver_audio_frames(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at);

    void add_video_sink(NonnullRefPtr<VideoFrameSink>);
    void remove_video_sink(VideoFrameSink const&);
    void deliver_video_frame(EncodedVideoFrame const&);
    // Asks the source for a key frame, for a sink that can't decode what it is given without one.
    void request_video_key_frame();
    void video_enabled_state_changed();
    void notify_video_sinks_of_output_change();
    // Makes the track one of a source that gives frames already encoded, which the track passes on to its sinks.
    void set_encoded_video_source(NonnullRefPtr<EncodedVideoSource>);

    // Makes the track one of a source that gives pictures, which the track gives as they are to the sinks that take
    // them so, and encodes for the others.
    void set_video_picture_source(NonnullRefPtr<VideoPictureSource>);
    VideoPictureSource* video_picture_source() const { return m_video_picture_source.ptr(); }
    // The source has permanently stopped giving pictures.
    // https://w3c.github.io/mediacapture-main/#track-ended
    void video_source_ended();
    void source_delivered_video_picture(MonotonicTime captured_at, bool size_changed);
    void discard_pending_video_frames();
    // Gives the source's latest picture to each sink that takes it as it is, wants one and holds none, as far as the
    // source lends it. A picture is stamped with when it was captured only as the source gives it. One that a sink
    // gets later, or again, is stamped with now.
    void give_latest_video_picture_to_sinks(Optional<MonotonicTime> captured_at = {});

    // Lets go of the source, for a track that ends or is destroyed.
    void leave_source();
    // Has the media of a clone use this track's source.
    void share_source_with_clone(TrackMedia& clone);

private:
    TrackMedia();

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;

    void stop_audio_capture();
    void audio_source_ended();

    // Whether the sink is given the source's latest picture as it is. If not, the track encodes for the sink.
    bool lends_pictures_to(VideoFrameSink const&) const;
    bool encodes_for(VideoFrameSink const&, Media::CodecID) const;
    void want_latest_video_picture_in_sinks();
    // A picture that the source has just given is stamped with when it was captured, and one given again with now.
    void encode_last_video_picture(Optional<MonotonicTime> captured_at = {});
    void deliver_encoded_video_picture(EncodedVideoFrame const&);
    void start_video_refresh();
    // Each sink takes frames from a key frame on. Returns whether a sink is waiting for one.
    bool give_video_frame_to_sinks(EncodedVideoFrame const&, bool is_rendering, Optional<Media::CodecID> codec_of_sinks);
    void stop_unwanted_video_encoders();
    void remove_detached_video_sinks();
    void stop_video_encoders();

    GC::Ptr<MediaStreamTrack> m_track;

    Optional<Utf16String> m_platform_device_id;

    GC::Weak<MediaDevices> m_media_devices;

    EndedCallbackId m_next_ended_callback_id { 1 };
    HashMap<EndedCallbackId, Function<void()>> m_ended_callbacks;

    Vector<NonnullRefPtr<VideoFrameSink>> m_video_sinks;

    // Keeps its latest picture, so that a sink that needs a key frame gets one when the source has nothing new.
    RefPtr<VideoPictureSource> m_video_picture_source;
    RefPtr<EncodedVideoSource> m_encoded_video_source;
    // When the source last gave a picture, or the track last repeated one.
    MonotonicTime m_last_video_picture_time { MonotonicTime::now() };
    RefPtr<Core::Timer> m_video_refresh_timer;
    // One for each codec that the track's sinks take its pictures in.
    HashMap<Media::CodecID, NonnullRefPtr<VideoTrackEncoder>> m_video_encoders;

    NonnullRefPtr<AudioFrameFanout> m_audio_fanout;
    RefPtr<Audio::RecordStream> m_audio_capture_stream;
    bool m_audio_capture_start_pending { false };
    u64 m_audio_capture_request_id { 0 };
};

}
