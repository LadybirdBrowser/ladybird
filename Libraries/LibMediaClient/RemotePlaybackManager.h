/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCore/Promise.h>
#include <LibGfx/Size.h>
#include <LibMedia/DemuxerScanState.h>
#include <LibMedia/Forward.h>
#include <LibMedia/MediaSourceExtensions/SourceBufferProcessor.h>
#include <LibMedia/MediaTime.h>
#include <LibMedia/MediaTimeline.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibMedia/PlaybackStates/AvailableData.h>
#include <LibMedia/PlaybackStates/PlaybackState.h>
#include <LibMedia/SeekMode.h>
#include <LibMedia/TimeRanges.h>
#include <LibMedia/Track.h>
#include <LibMedia/VideoSinkHandle.h>
#include <LibMediaClient/Forward.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/DecoderError.h>

namespace MediaClient {

// The renderer's face of a playback session in the media server. It mirrors what the server reports and reads the
// playback clock through shared memory, so nothing a script observes waits on the server.
class RemotePlaybackManager : public Weakable<RemotePlaybackManager> {
    AK_MAKE_NONCOPYABLE(RemotePlaybackManager);
    AK_MAKE_NONMOVABLE(RemotePlaybackManager);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The audio plays as part of the group.
    static NonnullOwnPtr<RemotePlaybackManager> create(Audio::PlaybackGroupId audio_group);
    static NonnullOwnPtr<RemotePlaybackManager> create_without_media_server();
    ~RemotePlaybackManager();

    u64 session_id() const { return m_session_id; }
    Client* client() { return m_client.ptr(); }

    AK::Duration duration() const { return m_timeline.duration; }
    void set_duration(AK::Duration);
    AK::Duration current_time() const;

    Optional<AK::UnixDateTime> start_time_realtime() const { return m_start_time_realtime; }
    AK::Duration earliest_possible_position() const { return m_timeline.earliest_possible_position; }

    Vector<Media::Track> const& video_tracks() const { return m_video_tracks; }
    Vector<Media::Track> const& audio_tracks() const { return m_audio_tracks; }
    Optional<Media::Track> preferred_video_track() const { return m_preferred_video_track; }
    Optional<Media::Track> preferred_audio_track() const { return m_preferred_audio_track; }

    Media::VideoSinkHandle reserve_video_sink_handle(Media::Track const&);
    void disable_video_sink_by_handle(Media::VideoSinkHandle);
    void set_video_sink_ticking(Media::VideoSinkHandle, bool);
    void set_video_resize_handler(Media::VideoSinkHandle, Function<void(Gfx::Size<u32>)>);

    void enable_an_audio_track(Media::Track const&);
    void disable_an_audio_track(Media::Track const&);

    struct AddedTracks {
        Vector<Media::Track> audio_tracks;
        Vector<Media::Track> video_tracks;
    };
    using AddMediaSourcePromise = Core::Promise<AddedTracks, Media::DecoderError>;
    NonnullRefPtr<AddMediaSourcePromise> add_media_source(RemoteMediaStream&);
    void remove_media_source(RemoteSourceBuffer const&);

    // Live playback stays open for new sources, even when it has none.
    void set_is_live();

    // A live source is one track of media that is handed over as it is produced, such as a MediaStreamTrack. What
    // arrives plays at the position playback has reached, rather than at a time of its own.
    using AddLiveSourcePromise = Core::Promise<Media::Track, Media::DecoderError>;
    struct LiveSource {
        u64 id { 0 };
        NonnullRefPtr<AddLiveSourcePromise> track;
    };
    LiveSource add_live_audio_source(u32 sample_rate, u8 channel_count, Utf16String const& label);
    // The size is that of the video's first frame, and is empty if it isn't known.
    LiveSource add_live_video_source(Utf16String const& label, Gfx::IntSize);
    // Whole frames of interleaved 32-bit float samples, in the format the source was added with.
    void add_to_live_audio_source(u64 source_id, ReadonlyBytes interleaved_samples);
    // The source timestamp only needs to advance at the rate the frames were captured at.
    void add_to_live_video_source(u64 source_id, Media::CodecID, bool is_key_frame, AK::Duration source_timestamp, ReadonlyBytes);
    void end_live_source(u64 source_id);
    // The video that the source is given can't be decoded until it includes a key frame.
    Function<void(u64 source_id)> on_live_source_key_frame_needed;

    void start();
    void play();
    void pause();
    void seek(AK::Duration timestamp, Media::SeekMode);

    bool is_playing() const { return m_is_playing; }
    Media::PlaybackState state() const;
    Media::AvailableData available_data() const { return m_available_data; }
    // Whether the playback state can only change through further input, such as more data or a seek.
    // Until the server reports where a seek landed, current_time() returns the requested timestamp, which a fast
    // seek may move earlier.
    bool knows_where_latest_seek_landed() const { return !m_seek_is_beginning; }
    bool playback_state_is_settled() const;
    Media::BufferedRanges buffered_time_ranges() const;
    // This is never more than one range, and that range may start and end at the same time.
    Optional<Media::TimeRanges::Range> seekable_time_ranges() const;
    // The range a live stream's player says can be sought to, besides the buffered ranges.
    void set_live_seekable_range(Optional<Media::TimeRanges::Range>);

    void set_volume(double);
    void set_playback_rate(float);

    // While a reporter is set, the server describes the playback to it at an interval.
    void set_debug_info_reporter(Function<void(Media::PlaybackDebugInfo)>);
    void set_audio_group(Audio::PlaybackGroupId);

    Function<void()> on_playback_state_change;
    Function<void()> on_playback_state_settled_change;
    Function<void(AK::Duration)> on_duration_change;
    Function<void()> on_buffered_ranges_change;
    // Called for each seek, before any state change the seek causes.
    Function<void(Media::SeekDecision)> on_seek_decided;
    // Called whenever an input of the seekable ranges changes: the duration, the buffered ranges, or the live seekable
    // range.
    Function<void()> on_seekable_ranges_change;
    Function<void(Media::DecoderError&&)> on_error;

    void register_source_buffer(Badge<RemoteSourceBuffer>, RemoteSourceBuffer&);
    void unregister_source_buffer(Badge<RemoteSourceBuffer>, RemoteSourceBuffer&);
    void source_buffer_state_changed(Badge<RemoteSourceBuffer>) { dispatch_buffered_ranges_change(); }

    void connection_lost(Badge<Client>) { handle_connection_lost(); }
    void clock_changed(Badge<Client>, Media::MediaTimeReader);
    void media_source_added(Badge<Client>, Optional<u64> stream_id, Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position, Media::DemuxerScanState);
    void source_buffer_media_source_added(Badge<Client>, u64 source_buffer_id, Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position);
    void media_stream_source_failed(Badge<Client>, u64 stream_id, Media::DecoderError);
    void duration_changed(Badge<Client>, AK::Duration);
    void debug_info_reported(Badge<Client>, Media::PlaybackDebugInfo);
    void seek_decided(Badge<Client>, u64 seek_request_id, Media::SeekDecision);
    void state_changed(Badge<Client>, u64 applied_seek_request_id, Media::PlaybackState, bool is_playing, Media::AvailableData, bool server_playback_state_is_settled, AK::Duration current_time);
    void media_stream_scan_state_changed(Badge<Client>, u64 stream_id, Media::DemuxerScanState);
    void error(Badge<Client>, Media::DecoderError);
    void video_resized(Badge<Client>, Media::VideoSinkHandle, Gfx::Size<u32>);
    void live_source_added(Badge<Client>, u64 source_id, Media::Track);
    void live_source_failed(Badge<Client>, u64 source_id, Media::DecoderError);
    void live_source_key_frame_needed(Badge<Client>, u64 source_id);
    void source_buffer_duration_received(Badge<Client>, u64 source_buffer_id, double duration);
    void source_buffer_first_initialization_segment_received(Badge<Client>, u64 source_buffer_id, Vector<Media::Track> const& audio_tracks, Vector<Media::Track> const& video_tracks, Vector<Media::Track> const& text_tracks);
    void source_buffer_coded_frames_processed(Badge<Client>, u64 source_buffer_id, AK::Duration group_end_timestamp);
    void source_buffer_append_completed(Badge<Client>, u64 source_buffer_id, u64 append_generation, Media::MediaSourceExtensions::PublishedState);
    void source_buffer_append_failed(Badge<Client>, u64 source_buffer_id, u64 append_generation, Media::MediaSourceExtensions::PublishedState);
    void source_buffer_removal_completed(Badge<Client>, u64 source_buffer_id, Media::MediaSourceExtensions::PublishedState);

private:
    struct VideoSink {
        explicit VideoSink(Media::Track const& track)
            : track(track)
        {
        }

        Media::Track track;
        Function<void(Gfx::Size<u32>)> on_resize;
    };

    struct MediaStreamSource {
        Vector<Media::Track> audio_tracks;
        Vector<Media::Track> video_tracks;
        Media::DemuxerScanState scan_state;
    };

    struct SourceBufferSource {
        RemoteSourceBuffer* source_buffer { nullptr };
        Vector<Media::Track> audio_tracks {};
        Vector<Media::Track> video_tracks {};
        // Tracks that the server reports after the removal was requested are ignored.
        bool is_removed { false };
    };

    RemotePlaybackManager(RefPtr<Client>, u64 session_id);

    bool can_send() const;
    bool has_reached_the_end() const;
    void handle_connection_lost();
    void dispatch_error(Media::DecoderError&&);
    void add_tracks_of_media_source(Vector<Media::Track> const& audio_tracks, Vector<Media::Track> const& video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position);
    RemoteSourceBuffer* find_source_buffer(u64 source_buffer_id);
    void dispatch_state_change() const;
    void advance_seek_request_id();
    void dispatch_playback_state_settled_change_if_changed(bool was_settled) const;
    void dispatch_buffered_ranges_change() const;
    void dispatch_seekable_ranges_change() const;
    bool source_has_enabled_track(ReadonlySpan<Media::Track> audio_tracks, ReadonlySpan<Media::Track> video_tracks) const;
    Media::CombinedScanState scan_state_for_enabled_tracks(Media::DemuxerScanState const&, ReadonlySpan<Media::Track> audio_tracks, ReadonlySpan<Media::Track> video_tracks) const;
    Vector<Media::CombinedScanState> enabled_source_scan_states() const;

    RefPtr<Client> m_client;
    Function<void(Media::PlaybackDebugInfo)> m_debug_info_reporter;
    u64 m_session_id { 0 };

    Optional<Media::MediaTimeReader> m_time_reader;
    Media::MediaTimeline m_timeline;
    bool m_duration_is_set_by_owner { false };
    bool m_is_live { false };
    Optional<AK::UnixDateTime> m_start_time_realtime;
    bool m_is_in_error_state { false };
    Vector<Media::Track> m_audio_tracks;
    Vector<Media::Track> m_video_tracks;
    Optional<Media::Track> m_preferred_audio_track;
    Optional<Media::Track> m_preferred_video_track;

    Media::PlaybackState m_state { Media::PlaybackState::Starting };
    bool m_is_playing { false };
    Media::AvailableData m_available_data { Media::AvailableData::None };

    // A seek reports its target as the current time until the server has chosen where it lands. State reported
    // before the server applied the latest seek request is stale, and is ignored.
    u64 m_latest_seek_request_id { 0 };
    // Track changes also advance the seek request ID, so they don't supersede the decision for the latest seek.
    u64 m_request_id_of_latest_seek { 0 };
    // Set from a seek until the server reports its state after applying the seek, unless the seek is skipped.
    bool m_seek_is_beginning { false };
    u64 m_latest_reported_seek_request_id { 0 };
    bool m_server_playback_state_is_settled { true };
    AK::Duration m_seek_timestamp;

    HashTable<Media::Track> m_enabled_audio_tracks;
    HashMap<Media::VideoSinkHandle, VideoSink> m_video_sinks;
    HashMap<u64, MediaStreamSource> m_media_stream_sources;
    HashMap<u64, SourceBufferSource> m_source_buffers;
    HashMap<u64, NonnullRefPtr<AddMediaSourcePromise>> m_pending_media_stream_sources;
    u64 m_next_live_source_id { 1 };
    HashMap<u64, NonnullRefPtr<AddLiveSourcePromise>> m_pending_live_sources;
};

}
