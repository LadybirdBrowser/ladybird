/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/FixedArray.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/Size.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/Export.h>
#include <LibMedia/MediaTime.h>
#include <LibMedia/Sinks/LiveAudioSink.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/CodedFrame.h>

namespace Media {

// A live track, whose media plays a fixed delay after it was captured, on the clock of the playback reading it. Only
// what can still be shown is held: the media from the live position on, and for video, from the keyframe before it.
// Video is handed out as a container would, with a configuration record, and H.264 and H.265 are taken in the byte
// stream format of Annex B, as WebRTC carries them, and handed out with length-prefixed NAL units.
class MEDIA_API LiveDemuxer final : public Demuxer {
public:
    // How long after it was captured media plays. The audio output asks for it some of this time ahead, and the rest is
    // for the media to get through the pipeline, and for media that arrives late, such as through a network.
    static constexpr AK::Duration PLAYBACK_DELAY = AK::Duration::from_milliseconds(150);
    static_assert(PLAYBACK_DELAY > LiveAudioSink::OUTPUT_LATENCY);
    // Audio is placed right after the audio before it when its time is this close to following on from it.
    static constexpr AK::Duration AUDIO_CONTIGUITY_TOLERANCE = AK::Duration::from_milliseconds(10);
    // Video that isn't being read piles up to this many frames, after which a new keyframe is needed.
    static constexpr size_t MAXIMUM_QUEUED_VIDEO_FRAMES = 120;
    // Media is held only this far past the live position, which is twice as far as media captured now is, so that a
    // source whose capture times run ahead can't make the demuxer hold media that would only play much later.
    static constexpr AK::Duration MAXIMUM_TIME_PAST_THE_LIVE_POSITION = PLAYBACK_DELAY + PLAYBACK_DELAY;
    // While a keyframe is awaited, it is asked for again at most this often.
    static constexpr AK::Duration KEYFRAME_REQUEST_INTERVAL = AK::Duration::from_milliseconds(500);

    // Audio is interleaved 32-bit float PCM in the given specification.
    static NonnullRefPtr<LiveDemuxer> create_for_audio(u64 track_identifier, Audio::SampleSpecification, Utf16String const& label = {});
    static NonnullRefPtr<LiveDemuxer> create_for_video(u64 track_identifier, Utf16String const& label = {});
    virtual ~LiveDemuxer() override;

    Track const& track() const { return m_track; }

    // The clock of the playback reading this track.
    void set_time_reader(MediaTimeReader);

    // Takes whole frames of native-endian 32-bit float samples, the first of which was captured at the given time.
    void push_audio(ReadonlyBytes interleaved_samples, MonotonicTime captured_at);
    void push_video_frame(CodecID, FrameFlags, MonotonicTime captured_at, FixedArray<u8> data);
    // A disabled video track shows a black frame instead of the frames it is given, at the size their keyframes have,
    // or the picture size given here, for a source that gives no frames while disabled.
    void set_enabled(bool, Optional<Gfx::IntSize> picture_size = {});
    // Called on the thread that created the demuxer, when the frames to come can't be decoded without a keyframe.
    Function<void()> on_keyframe_needed;

    // Once the media given so far has played, the track has reached its end.
    void end();

    virtual DecoderErrorOr<void> create_context_for_track(Track const&) override;
    virtual DecoderErrorOr<Vector<Track>> get_tracks_for_type(TrackType) override;
    virtual DecoderErrorOr<Optional<Track>> get_preferred_track_for_type(TrackType) override;
    virtual DecoderErrorOr<CodedFrame> get_next_sample_for_track(Track const&) override;
    virtual String name() const override { return "Live Source"_string; }
    virtual AK::Duration select_fast_seek_target_for_track(Track const&, AK::Duration target, SeekMode) override;
    virtual DecoderErrorOr<DemuxerSeekResult> seek_to_most_recent_keyframe(Track const&, AK::Duration timestamp, DemuxerSeekOptions) override;
    virtual DecoderErrorOr<AK::Duration> duration_of_track(Track const&) override;
    virtual DecoderErrorOr<AK::Duration> total_duration() override;
    virtual DemuxerScanState const& scan_state() const LIFETIME_BOUND override;
    virtual void set_scan_state_change_handler(ScanStateChangeHandler) override;
    virtual void set_blocking_reads_aborted_for_track(Track const&) override;
    virtual void reset_blocking_reads_aborted_for_track(Track const&) override;
    virtual void set_read_blocked_change_handler_for_track(Track const&, ReadBlockedChangeHandler) override;

private:
    explicit LiveDemuxer(Track);

    AK::Duration timestamp_of_while_locked(MonotonicTime captured_at);
    i64 frame_index_at(AK::Duration) const;
    AK::Duration time_at_frame_index(i64) const;
    void drop_media_before_the_live_position_while_locked();
    static bool is_too_far_past_the_live_position(MonotonicTime captured_at);
    void set_read_is_blocked_while_locked(bool);
    DecoderErrorOr<CodedFrame> get_next_audio_block();
    DecoderErrorOr<CodedFrame> get_next_video_frame();
    void request_keyframe_while_locked();
    void request_keyframe_again_while_locked();
    void follow_video_format_while_locked(CodecID, ReadonlyBytes data);
    void note_video_size_while_locked(Gfx::IntSize);
    void queue_black_frame_while_locked(MonotonicTime captured_at);

    Track m_track;
    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;

    mutable Mutex m_mutex;
    ConditionVariable m_data_changed { m_mutex };
    Atomic<bool> m_aborted { false };
    bool m_ended { false };
    bool m_needs_codec_configuration { true };
    Optional<MediaTimeReader> m_time_reader;
    ReadBlockedChangeHandler m_read_blocked_change_handler;
    bool m_read_is_blocked { false };

    // Where the clock was at a monotonic time, taken from the clock after a seek and kept once the clock has started
    // advancing. Media is placed on the playback's timeline from it.
    struct ClockAnchor {
        MonotonicTime monotonic_time;
        AK::Duration time;
        bool is_advancing { false };
    };
    Optional<ClockAnchor> m_clock_anchor;

    struct PendingAudio {
        MonotonicTime captured_at;
        Vector<float> samples;
        size_t frames_taken { 0 };
    };
    Vector<PendingAudio> m_pending_audio;
    // Where the audio read last ended, so that the next audio follows on from it.
    Optional<i64> m_next_audio_frame_index;

    struct CodecConfiguration : RefCounted<CodecConfiguration> {
        explicit CodecConfiguration(FixedArray<u8> data)
            : data(move(data))
        {
        }
        FixedArray<u8> data;
    };

    struct PendingVideoFrame {
        CodecID codec_id { CodecID::Unknown };
        FrameFlags flags { FrameFlags::None };
        MonotonicTime captured_at;
        AK::Duration duration;
        FixedArray<u8> data;
        // What the frame is decoded with, if its codec needs a configuration.
        RefPtr<CodecConfiguration const> codec_configuration;
    };
    // Takes a frame that the track gave, which lasts until the next one.
    void queue_video_frame_while_locked(PendingVideoFrame);
    // Returns whether the frame was kept.
    bool append_video_frame_while_locked(PendingVideoFrame);
    Vector<PendingVideoFrame> m_video_frames;
    bool m_waiting_for_keyframe { true };
    // Like a file's headers, a video track's first keyframe tells what the track holds, and the track isn't reported
    // until one has arrived or the track has ended.
    bool m_video_track_is_known { false };
    bool m_keyframe_request_is_pending { false };
    Optional<MonotonicTime> m_last_keyframe_request_time;
    bool m_enabled { true };
    // The size of the pictures that the latest keyframe started, and of the black frame shown while disabled.
    Optional<Gfx::IntSize> m_video_size;
    Optional<Gfx::IntSize> m_black_frame_size;
    bool m_reader_depends_on_earlier_frames { false };
    Optional<MonotonicTime> m_last_video_captured_at;
    // When the end of the media given so far was captured.
    Optional<MonotonicTime> m_given_media_captured_until;
    OwnPtr<Codecs::StreamFormatTracker> m_video_format_tracker;
    RefPtr<CodecConfiguration const> m_video_codec_configuration;
    // The decoder is configured anew when a frame needs a different codec or configuration from the one read before.
    Optional<CodecID> m_last_read_codec_id;
    RefPtr<CodecConfiguration const> m_last_read_codec_configuration;
    Optional<AK::Duration> m_last_video_timestamp;

    // Only touched on the thread that created the demuxer.
    DemuxerScanState m_scan_state;
    ScanStateChangeHandler m_scan_state_change_handler;
};

}
