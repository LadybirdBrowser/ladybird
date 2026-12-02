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
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibGC/Function.h>
#include <LibGC/Weak.h>
#include <LibGfx/Size.h>
#include <LibMedia/I420Picture.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Bindings/MediaStreamConstraints.h>
#include <LibWeb/Bindings/MediaStreamTrack.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Audio {

class RecordStream;

}

namespace Web::MediaCapture {

using MediaStreamTrackKind = Bindings::MediaStreamTrackKind;
using MediaStreamTrackState = Bindings::MediaStreamTrackState;
using ConstrainBooleanOrDOMStringParameters = Bindings::ConstrainBooleanOrDOMStringParameters;
using ConstrainBooleanParameters = Bindings::ConstrainBooleanParameters;
using ConstrainDOMStringParameters = Bindings::ConstrainDOMStringParameters;
using ConstrainDoubleRange = Bindings::ConstrainDoubleRange;
using ConstrainULongRange = Bindings::ConstrainULongRange;
using DoubleRange = Bindings::DoubleRange;
using MediaTrackCapabilities = Bindings::MediaTrackCapabilities;
using MediaTrackConstraintSet = Bindings::MediaTrackConstraintSet;
using MediaTrackConstraints = Bindings::MediaTrackConstraints;
using MediaTrackSettings = Bindings::MediaTrackSettings;
using ULongRange = Bindings::ULongRange;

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
    // Set while the frames since the last key frame have not all been delivered.
    bool needs_key_frame { true };
    // The codec the sink takes frames in, from a track that encodes for its sinks; any, if there is none. Set before
    // the sink is added to a track. A track that carries frames as its source encoded them gives every sink those.
    Optional<Media::CodecID> codec;
    // Called when the track's output is enabled or disabled, or it is muted, unmuted or ended, and while the track is
    // disabled, when the size of its source's pictures changes.
    Function<void()> on_output_change;
};

// Spec: https://w3c.github.io/mediacapture-main/#mediastreamtrack
class MediaStreamTrack : public DOM::EventTarget {
    WEB_WRAPPABLE(MediaStreamTrack, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(MediaStreamTrack);

public:
    static GC::Ref<MediaStreamTrack> create(MediaStreamTrackKind, Optional<Utf16String> label = {}, bool muted = false);

    // Out-of-line: destroying RefPtr<Audio::RecordStream> requires the complete type.
    virtual ~MediaStreamTrack() override;

    MediaStreamTrackKind track_kind() const { return m_kind; }
    Utf16String const& id() const { return m_id; }
    Utf16String const& label() const { return m_label; }

    bool enabled() const { return m_enabled; }
    void set_enabled(bool enabled);

    bool muted() const { return m_muted; }
    // For the track's source to say whether it has media to give at the moment.
    void set_muted(bool);
    // https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    // the track's output is disabled, i.e. the track is disabled and/or muted
    bool output_is_disabled() const { return !m_enabled || m_muted; }

    MediaStreamTrackState track_ready_state() const { return m_state; }

    using EndedCallbackId = u64;
    EndedCallbackId add_ended_callback(Function<void()>);
    void remove_ended_callback(EndedCallbackId);

    // A device-backed track captures from its device from here until it ends, whether or not anything consumes it.
    // Without on_started, a device that won't open ends the track.
    void start_audio_capture(GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started = {});

    void stop();
    void end();
    GC::Ref<MediaStreamTrack> clone() const;

    // Ties a microphone track to the MediaDevices that made it, which ends the track, and any clone of it, with the
    // permission.
    void set_media_devices(Badge<MediaDevices>, MediaDevices&, Utf16String platform_device_id);

    bool is_audio() const;
    bool is_video() const;

    MediaTrackCapabilities get_capabilities() const { return {}; }
    MediaTrackConstraints const& get_constraints() const;
    MediaTrackSettings const& get_settings() const;
    GC::Ref<WebIDL::Promise> apply_constraints(JS::Object const& relevant_global_object, Optional<MediaTrackConstraints> constraints);
    void set_settings(MediaTrackSettings settings);
    // The size of the latest picture from a source that gives pictures, which it does whether or not it is enabled.
    Optional<Gfx::IntSize> video_picture_size() const
    {
        if (!m_last_video_picture)
            return {};
        return Gfx::IntSize { static_cast<int>(m_last_video_picture->width()), static_cast<int>(m_last_video_picture->height()) };
    }

    Optional<Utf16String> device_id() const;
    u32 sample_rate_hz() const;
    u32 channel_count() const;

    u64 provider_id() const { return m_provider_id; }

    void add_audio_sink(NonnullRefPtr<AudioFrameSink>);
    void remove_audio_sink(AudioFrameSink const&);

    void deliver_audio_frames(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at);

    void add_video_sink(NonnullRefPtr<VideoFrameSink>);
    void remove_video_sink(VideoFrameSink const&);
    void deliver_video_frame(EncodedVideoFrame const&);
    // Asks the source for a key frame, for a sink that can't decode what it is given without one.
    void request_video_key_frame();
    // Makes the track one of a source that gives frames already encoded, which the track passes on to its sinks.
    void set_encoded_video_source(NonnullRefPtr<EncodedVideoSource>);
    EncodedVideoSource* encoded_video_source() const { return m_encoded_video_source.ptr(); }

    // Makes the track one of a source that gives pictures, which the track encodes for its sinks.
    void set_video_picture_source(NonnullRefPtr<VideoPictureSource>);
    // The source has permanently stopped giving pictures.
    // https://w3c.github.io/mediacapture-main/#track-ended
    void video_source_ended();
    void deliver_video_picture(NonnullRefPtr<Media::I420Picture>, MonotonicTime captured_at);

protected:
    explicit MediaStreamTrack();

    // The first step of https://w3c.github.io/mediacapture-main/#dfn-create-a-mediastreamtrack, for a track that
    // was allocated as its source's kind of track.
    void initialize_track(MediaStreamTrackKind, Optional<Utf16String> label, bool muted);

    // Makes the object that clone() fills in, of the same type as this one.
    virtual GC::Ref<MediaStreamTrack> allocate_clone() const;

    virtual void finalize() override;

private:
    void apply_constraints_impl(Optional<MediaTrackConstraints> constraints);

    void stop_audio_capture();
    void audio_source_ended();
    void update_audio_silence_state() { m_audio_fanout->set_silenced(!m_enabled || m_muted || m_state == MediaStreamTrackState::Ended); }

    static Atomic<u64> s_next_provider_id;

    MediaStreamTrackKind m_kind { MediaStreamTrackKind::Audio };
    Utf16String m_id;
    Utf16String m_label;
    bool m_enabled { true };
    bool m_muted { false };
    MediaStreamTrackState m_state { MediaStreamTrackState::Live };

    MediaTrackConstraints m_constraints;
    MediaTrackSettings m_settings;
    Optional<Utf16String> m_platform_device_id;

    u64 m_provider_id { 0 };
    GC::Weak<MediaDevices> m_media_devices;

    EndedCallbackId m_next_ended_callback_id { 1 };
    HashMap<EndedCallbackId, Function<void()>> m_ended_callbacks;

    Vector<NonnullRefPtr<VideoFrameSink>> m_video_sinks;

    void video_enabled_state_changed();
    void notify_video_sinks_of_output_change();
    // A picture that the source has just given is stamped with when it was captured, and one given again with now.
    void encode_last_video_picture(Optional<MonotonicTime> captured_at = {});
    void deliver_encoded_video_picture(EncodedVideoFrame const&);
    // Each sink takes frames from a key frame on. Returns whether a sink is waiting for one.
    bool give_video_frame_to_sinks(EncodedVideoFrame const&, bool is_rendering, Optional<Media::CodecID> codec_of_sinks);
    void stop_unwanted_video_encoders();
    void remove_detached_video_sinks();
    void stop_video_encoders();

    RefPtr<VideoPictureSource> m_video_picture_source;
    RefPtr<EncodedVideoSource> m_encoded_video_source;
    // Kept so that a sink that needs a key frame gets one though the source has nothing new to show.
    RefPtr<Media::I420Picture> m_last_video_picture;
    MonotonicTime m_last_video_encode_time { MonotonicTime::now() };
    RefPtr<Core::Timer> m_video_refresh_timer;
    // One for each codec that the track's sinks take its pictures in.
    HashMap<Media::CodecID, NonnullRefPtr<VideoTrackEncoder>> m_video_encoders;

    NonnullRefPtr<AudioFrameFanout> m_audio_fanout;
    RefPtr<Audio::RecordStream> m_audio_capture_stream;
    bool m_audio_capture_start_pending { false };
    u64 m_audio_capture_request_id { 0 };
};

}
