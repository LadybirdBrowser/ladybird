/*
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Badge.h>
#include <AK/Debug.h>
#include <AK/FixedArray.h>
#include <AK/Forward.h>
#include <AK/HashTable.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/ThreadID.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Promise.h>
#include <LibCore/Timer.h>
#include <LibMedia/DemuxerScanState.h>
#include <LibMedia/Export.h>
#include <LibMedia/Forward.h>
#include <LibMedia/MediaClock.h>
#include <LibMedia/MediaTime.h>
#include <LibMedia/MediaTimeline.h>
#include <LibMedia/PipelineStatus.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibMedia/PlaybackMode.h>
#include <LibMedia/PlaybackStates/Forward.h>
#include <LibMedia/PlaybackStates/PlaybackState.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <LibMedia/Sinks/RemoteVideoSink.h>
#include <LibMedia/Sinks/VideoSinkTicking.h>
#include <LibMedia/TimeRanges.h>
#include <LibMedia/Track.h>
#include <LibMedia/VideoSinkHandle.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/FrameFlags.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>

namespace Media {

class LiveDemuxer;
class WeakPlaybackManagerLink;
class WeakPlaybackManager;

class MEDIA_API PlaybackManager final {
    AK_MAKE_NONCOPYABLE(PlaybackManager);
    AK_MAKE_NONMOVABLE(PlaybackManager);

#define __MAKE_PLAYBACK_STATE_HANDLER_FRIEND(clazz) \
    friend class clazz;
    ENUMERATE_PLAYBACK_STATE_HANDLERS(__MAKE_PLAYBACK_STATE_HANDLER_FRIEND)
#undef __MAKE_PLAYBACK_STATE_HANDLER_FRIEND

public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr size_t EXPECTED_VIDEO_TRACK_COUNT = 1;

    using VideoTracks = Vector<Track, EXPECTED_VIDEO_TRACK_COUNT>;

    static constexpr size_t EXPECTED_AUDIO_TRACK_COUNT = 1;

    using AudioTracks = Vector<Track, EXPECTED_AUDIO_TRACK_COUNT>;

    // Shared with the proxies of a playback manager in another process, so that both report the same ranges.
    static Optional<TimeRanges::Range> seekable_time_range(TimeRanges const& buffered, MediaTimeline const&);
    static BufferedRanges buffered_time_ranges_of_sources(ReadonlySpan<CombinedScanState> enabled_sources, MediaTimeline const&);

    static NonnullOwnPtr<PlaybackManager> create(NonnullRefPtr<AudioOutputFactory>, PlaybackMode = PlaybackMode::Default);
    ~PlaybackManager();

    AK::Duration duration() const { return m_timeline.duration; }
    void set_duration(AK::Duration);
    AK::Duration current_time() const;

    Optional<AK::UnixDateTime> start_time_realtime() const { return m_start_time_realtime; }
    AK::Duration earliest_possible_position() const { return m_timeline.earliest_possible_position; }

    auto const& video_tracks() const { return m_video_tracks; }
    auto const& audio_tracks() const { return m_audio_tracks; }
    Optional<Track> preferred_video_track() { return m_preferred_video_track; }
    Optional<Track> preferred_audio_track() { return m_preferred_audio_track; }

    // Playback that ended because nothing was enabled may resume only while the owner has not observed the end.
    enum class ResumeEndedPlayback : u8 {
        No,
        Yes,
    };
    VideoSinkHandle reserve_video_sink_handle(Track const&);
    void disable_video_sink_by_handle(VideoSinkHandle);
    static void set_video_sink_ticking(VideoSinkHandle, bool);
    void set_video_resize_handler(VideoSinkHandle, Function<void(Gfx::Size<u32>)>);

    void enable_an_audio_track(Track const&, ResumeEndedPlayback);
    void disable_an_audio_track(Track const&);

    bool track_is_enabled(Track const&) const;

    void start();
    void play();
    void pause();
    void seek(AK::Duration timestamp, SeekMode);

    bool is_playing();
    PlaybackState state();
    AvailableData available_data();
    BufferedRanges buffered_time_ranges() const;
    // This is never more than one range, and that range may start and end at the same time.
    Optional<TimeRanges::Range> seekable_time_ranges() const;
    // The range a live stream's player says can be sought to, besides the buffered ranges.
    void set_live_seekable_range(Optional<TimeRanges::Range>);
    // Whether the playback state can only change through further input, such as more data or a seek.
    bool playback_state_is_settled() const { return m_playback_state_is_settled; }
    // Called after data is added, so that the playback state is known to be unsettled before the addition is reported
    // as done.
    void update_whether_playback_state_is_settled();

    void set_volume(double);
    void set_playback_rate(float);

    // While a reporter is set, the playback is described to it at an interval, for people diagnosing it. Its tracks
    // only do the work of describing themselves while one is set.
    using DebugInfoReporter = Function<void(PlaybackDebugInfo)>;
    void set_debug_info_reporter(DebugInfoReporter);

    Function<void()> on_playback_state_change;
    Function<void()> on_playback_state_settled_change;
    Function<void(AK::Duration)> on_duration_change;
    Function<void()> on_buffered_ranges_change;
    // Called for each seek, before any state change the seek causes.
    Function<void(SeekDecision)> on_seek_decided;
    Function<void(DecoderError&&)> on_error;

    struct AddedTracks {
        NonnullRefPtr<Demuxer> demuxer;
        Vector<Track> audio_tracks;
        Vector<Track> video_tracks;
    };
    // Settles on the thread that added the source, once its metadata is parsed and its tracks are added.
    using AddMediaSourcePromise = Core::Promise<AddedTracks, DecoderError>;
    NonnullRefPtr<AddMediaSourcePromise> add_media_source(NonnullRefPtr<MediaStream> const&);
    NonnullRefPtr<AddMediaSourcePromise> add_media_source(NonnullRefPtr<Demuxer> const&);
    // A source removed while it is still being added is abandoned, and its promise never settles.
    void remove_media_source(Demuxer const&);

    // A live source supplies one track at the current playback position, synchronized with the other live sources.
    NonnullRefPtr<AddMediaSourcePromise> add_live_source(NonnullRefPtr<LiveDemuxer> const&);
    // Send audio directly through LiveDemuxer::push_audio(); playback places video on the shared timeline.
    // Source timestamps only need to advance at the capture rate.
    void add_to_live_video_source(LiveDemuxer&, CodecID, FrameFlags, AK::Duration source_timestamp, FixedArray<u8> data);

    struct RemoteVideoEdge {
        NonnullRefPtr<RemoteVideoSink> sink;
        MediaTimeReader time_reader;
    };
    // The edge is created unattached, so the caller can transmit it to its consumer before the pump
    // can produce any traffic; attach_video_edge() then starts the flow.
    static bool has_video_sink_handle(Badge<VideoPresentationServerConnection>, VideoSinkHandle);
    static ErrorOr<RemoteVideoEdge> create_video_edge(Badge<VideoPresentationServerConnection>, VideoSinkHandle, RemoteVideoSink::Delegates);
    static void attach_video_edge(Badge<VideoPresentationServerConnection>, VideoSinkHandle, NonnullRefPtr<RemoteVideoSink> const&);
    static void release_video_edge(Badge<VideoPresentationServerConnection>, VideoSinkHandle, VideoSink const& released_sink);

    // For a process hosting playback on behalf of an owner in another process; not owner API.
    struct HostHooks {
        Function<void(MediaTimeReader const&)> on_clock_changed;
    };
    void set_host_hooks(HostHooks);
    MediaTimeReader const& time_reader() const { return m_time_reader; }
    // Registers a handle allocated by the owner's process for the track's producer.
    void reserve_video_sink_handle(Track const&, VideoSinkHandle, ResumeEndedPlayback);

private:
    struct VideoTrackData {
        Track track;
        NonnullRefPtr<Demuxer> demuxer;
        NonnullRefPtr<DecodedVideoProducer> producer;
        Optional<VideoSinkHandle> handle { OptionalNone() };
        RefPtr<VideoSink> video_sink { nullptr };
        // The sink above, when it is the pump of a cross-process edge.
        RefPtr<RemoteVideoSink> video_edge_sink { nullptr };
        PipelineStatus sink_status { PipelineStatus::Pending };
        PipelineCheckpoint sink_checkpoint { 0 };
        // While ticking, or until the owner decides, the sink's dispatched status is live and remains the sole ending
        // authority; while unticked, it is stale and the track ends at its verified end time.
        VideoSinkTicking ticking { VideoSinkTicking::Undecided };
        Function<void(Gfx::Size<u32>)> on_resize { nullptr };
    };
    using VideoTrackDatas = Vector<VideoTrackData, EXPECTED_VIDEO_TRACK_COUNT>;

    struct AudioTrackData {
        Track track;
        NonnullRefPtr<Demuxer> demuxer;
        NonnullRefPtr<DecodedAudioProducer> producer;
        bool enabled { false };
    };
    using AudioTrackDatas = Vector<AudioTrackData, EXPECTED_AUDIO_TRACK_COUNT>;

    PlaybackManager(NonnullRefPtr<AudioOutputFactory>, PlaybackMode);

    WeakPlaybackManager weak();

    void apply_track_change_to_ended_state(ResumeEndedPlayback);
    void reseek_audio_sink_input();
    void seek_clock_and_video_sinks(AK::Duration);
    void seek_tracks_with_invalidated_data(Demuxer const&, TimeRanges const& invalidated_ranges);
    void resume_clock_and_notify_video_sinks();
    void pause_clock();
    // Live media resumes with what is being captured now, not with what was captured before the pause.
    void catch_up_with_live_media();
    bool has_audio_sink() const { return m_audio_sink != nullptr; }
    void notify_video_sinks_of_clock_resumption();

    void set_clock(NonnullRefPtr<MediaClock> const&);
    // Timeline position for synchronizing newly arrived live media.
    AK::Duration live_edge() const;
    void create_audio_sink();
    void disable_audio();
    PlaybackDebugInfo debug_info() const;

    void set_up_producers();
    void attach_video_sink(VideoTrackData&, NonnullRefPtr<VideoSink>);
    static void disconnect_video_sink(VideoTrackData&);
    void detach_video_sink(VideoSinkHandle);
    void on_audio_sink_state_changed(PipelineStatus, PipelineCheckpoint);
    void on_video_sink_state_changed(Track const&, PipelineStatus, PipelineCheckpoint);
    void update_duration_from_scan_states();
    bool source_has_enabled_track(Demuxer const&) const;
    Optional<AK::Duration> verified_end_time_for_source(Demuxer const&) const;
    CombinedScanState scan_state_for_enabled_tracks(Demuxer const&) const;
    Vector<CombinedScanState, 2> enabled_source_scan_states() const;
    void update_pipeline_state();
    void hand_out_latest_checkpoint();
    bool every_waiting_sink_has_reported_the_latest_checkpoint() const;
    void set_whether_playback_state_is_settled(PipelineStatus combined_status);
    void dispatch_playback_state_settled_change_if_changed(bool was_settled);
    void reset_pipeline_state();
    PipelineStatus combined_pipeline_status() const;
    void check_for_demuxed_duration_change(AK::Duration);
    void dispatch_error(DecoderError&&);
    static void reject_media_source(WeakPlaybackManager, NonnullRefPtr<AddMediaSourcePromise>&&, Core::EventLoop& main_thread_event_loop, DecoderError);
    bool finish_media_source_addition(AddMediaSourcePromise const&);
    void dispatch_buffered_ranges_change();

    template<typename Self>
    decltype(auto) get_video_data_for_track(this Self&& self, Track const& track)
    {
        for (auto& track_data : self.m_video_track_datas) {
            if (track_data.track == track)
                return track_data;
        }

        VERIFY_NOT_REACHED();
    }
    // Handles are never reused, so a superseded or released handle simply finds no track data.
    template<typename Self>
    auto* find_video_data_for_handle(this Self&& self, VideoSinkHandle handle)
    {
        for (auto& track_data : self.m_video_track_datas) {
            if (track_data.handle == handle)
                return &track_data;
        }
        return static_cast<decltype(&self.m_video_track_datas[0])>(nullptr);
    }
    template<typename Self>
    decltype(auto) get_video_data_for_handle(this Self&& self, VideoSinkHandle handle)
    {
        auto* track_data = self.find_video_data_for_handle(handle);
        VERIFY(track_data != nullptr);
        return *track_data;
    }
    template<typename Self>
    decltype(auto) get_audio_data_for_track(this Self&& self, Track const& track)
    {
        for (auto& track_data : self.m_audio_track_datas) {
            if (track_data.track == track)
                return track_data;
        }

        VERIFY_NOT_REACHED();
    }

    static DecoderErrorOr<void> prepare_playback_from_demuxer(WeakPlaybackManager const&, NonnullRefPtr<Demuxer> const&, Core::EventLoop&, NonnullRefPtr<AddMediaSourcePromise>&);

    template<typename T, typename... Args>
    void replace_state_handler(Args&&... args);
    inline void dispatch_state_change() const;

    struct SeekTarget {
        AK::Duration timestamp;
        SeekMode mode;
    };

    Optional<SeekTarget> decide_seek_target(AK::Duration, SeekMode) const;

    OwnPtr<PlaybackStateHandler> m_handler;

    NonnullRefPtr<WeakPlaybackManagerLink> m_weak_link;

    NonnullRefPtr<AudioOutputFactory> m_audio_output_factory;
    // Why audio is not played, once its output failed to open.
    Optional<String> m_audio_disabled_reason;
    DebugInfoReporter m_debug_info_reporter;
    RefPtr<Core::Timer> m_debug_info_timer;
    NonnullRefPtr<MediaClock> m_clock;
    MediaTimeReader m_time_reader;
    HostHooks m_host_hooks;
    Vector<NonnullRefPtr<LiveDemuxer>> m_live_sources;
    float m_playback_rate { 1.0f };
    double m_volume { 1.0 };

    PlaybackMode m_mode { PlaybackMode::Default };
    bool m_started { false };

    Vector<NonnullRefPtr<Demuxer>> m_demuxers;

    struct MediaSourceBeingAdded {
        AddMediaSourcePromise const* promise;
        RefPtr<Demuxer> demuxer;
    };
    Vector<MediaSourceBeingAdded> m_media_sources_being_added;

    VideoTracks m_video_tracks;
    VideoTrackDatas m_video_track_datas;

    RefPtr<AudioMixer> m_audio_mixer;
    RefPtr<AudioTimeStretchProcessor> m_audio_time_stretch_processor;
    RefPtr<AudioOutputSink> m_audio_sink;
    AudioTracks m_audio_tracks;
    AudioTrackDatas m_audio_track_datas;

    Optional<Track> m_preferred_video_track;
    Optional<Track> m_preferred_audio_track;

    MediaTimeline m_timeline;
    bool m_duration_is_set_by_owner { false };
    Optional<AK::UnixDateTime> m_start_time_realtime;

    PipelineStatus m_audio_sink_status { PipelineStatus::HaveData };
    PipelineCheckpoint m_audio_sink_checkpoint { 0 };
    Atomic<PipelineCheckpoint> m_latest_checkpoint { 0 };
    PipelineStatus m_last_traced_combined_status { PipelineStatus::Pending };
    bool m_playback_state_is_settled { true };

    bool m_is_in_error_state { false };
};

template<typename T, typename... Args>
void PlaybackManager::replace_state_handler(Args&&... args)
{
    auto previous_state = m_handler->state();
    m_handler->on_exit();

    OwnPtr<PlaybackStateHandler> new_handler = make<T>(*this, args...);
    m_handler.swap(new_handler);

    m_handler->on_enter();
    dbgln_if(PLAYBACK_MANAGER_DEBUG, "PlaybackManager({:p}): {} -> {}", this, previous_state, m_handler->state());
    dispatch_state_change();
}

void PlaybackManager::dispatch_state_change() const
{
    if (on_playback_state_change)
        on_playback_state_change();
}

class WeakPlaybackManagerLink : public AtomicRefCounted<WeakPlaybackManagerLink> {
public:
    WeakPlaybackManagerLink(PlaybackManager& manager)
        : m_manager(&manager)
    {
    }

    bool is_alive() const
    {
        verify_thread_is_originating_thread();
        return m_manager != nullptr;
    }
    PlaybackManager& get() const
    {
        VERIFY(is_alive());
        return *m_manager;
    }

    void revoke(Badge<PlaybackManager>)
    {
        MutexLocker locker { m_mutex };
        m_manager = nullptr;
    }

private:
    void verify_thread_is_originating_thread() const
    {
        VERIFY(m_originating_thread_id.is_current_thread());
    }

    mutable Mutex m_mutex;
    PlaybackManager* m_manager { nullptr };
    AK::ThreadID m_originating_thread_id { AK::ThreadID::current() };
};

class WeakPlaybackManager {
    AK_MAKE_DEFAULT_COPYABLE(WeakPlaybackManager);
    AK_MAKE_DEFAULT_MOVABLE(WeakPlaybackManager);

public:
    WeakPlaybackManager(WeakPlaybackManagerLink& link)
        : m_link(link)
    {
    }

    operator bool() const
    {
        return m_link->is_alive();
    }

    PlaybackManager& operator*() const
    {
        return m_link->get();
    }

    PlaybackManager* operator->() const
    {
        return &m_link->get();
    }

private:
    NonnullRefPtr<WeakPlaybackManagerLink> m_link;
};

}
