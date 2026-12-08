/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibCore/Promise.h>
#include <LibGfx/Size.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>
#include <LibWeb/MediaClient/Track.h>

namespace Media {

struct PlaybackDebugInfo;

}

namespace MediaClient {

struct TimeRange {
    AK::Duration start;
    AK::Duration end;
};

class TimeRanges {
public:
    void append(TimeRange range) { m_ranges.append(range); }
    size_t size() const { return m_ranges.size(); }
    auto begin() const { return m_ranges.begin(); }
    auto end() const { return m_ranges.end(); }

private:
    Vector<TimeRange> m_ranges;
};

struct BufferedRanges {
    TimeRanges time_ranges;
    bool resource_is_complete { false };
};

// The renderer's face of a playback session in the media server, which the client in Rust mirrors.
class WEB_API RemotePlaybackManager : public Weakable<RemotePlaybackManager> {
    AK_MAKE_NONCOPYABLE(RemotePlaybackManager);
    AK_MAKE_NONMOVABLE(RemotePlaybackManager);

public:
    AK_ALLOC_WITH_KMALLOC;

    // The audio plays as part of the group.
    static NonnullOwnPtr<RemotePlaybackManager> create(Audio::PlaybackGroupId audio_group, PlaybackMode = PlaybackMode::Default);
    static NonnullOwnPtr<RemotePlaybackManager> create_without_media_server();
    ~RemotePlaybackManager();

    RustFFI::RemotePlaybackManager const& rust_playback_manager() const { return *m_playback_manager; }

    AK::Duration duration() const;
    void set_duration(AK::Duration);
    AK::Duration current_time() const;

    Optional<AK::UnixDateTime> start_time_realtime() const;
    AK::Duration earliest_possible_position() const;

    Vector<Track> video_tracks() const;
    Vector<Track> audio_tracks() const;
    Optional<Track> preferred_video_track() const;
    Optional<Track> preferred_audio_track() const;

    Compositing::VideoSinkHandle reserve_video_sink_handle(Track const&);
    void disable_video_sink_by_handle(Compositing::VideoSinkHandle);
    void set_video_sink_ticking(Compositing::VideoSinkHandle, bool);
    void set_video_resize_handler(Compositing::VideoSinkHandle, Function<void(Gfx::Size<u32>)>);

    void enable_an_audio_track(Track const&);
    void disable_an_audio_track(Track const&);

    struct AddedTracks {
        Vector<Track> audio_tracks;
        Vector<Track> video_tracks;
    };
    using AddMediaSourcePromise = Core::Promise<AddedTracks, DecoderError>;
    NonnullRefPtr<AddMediaSourcePromise> add_media_source(RemoteMediaStream&);
    void remove_media_source(RemoteLiveSource const&);

    void start();
    void play();
    void pause();
    void seek(AK::Duration timestamp, SeekMode);

    bool is_playing() const;
    PlaybackState state() const;
    AvailableData available_data() const;
    bool knows_where_latest_seek_landed() const;
    bool playback_state_is_settled() const;
    BufferedRanges buffered_time_ranges() const;
    // The buffered range containing the given point, or the nearest range after it.
    Optional<TimeRange> buffered_range_at_or_after(AK::Duration) const;
    // This is never more than one range, and that range may start and end at the same time.
    Optional<TimeRange> seekable_time_ranges() const;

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
    Function<void(SeekDecision)> on_seek_decided;
    // Called whenever an input of the seekable ranges changes: the duration, the buffered ranges, or the live seekable
    // range.
    Function<void()> on_seekable_ranges_change;
    Function<void(DecoderError&&)> on_error;

private:
    explicit RemotePlaybackManager(RustFFI::RemotePlaybackManager const*);

    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
    RustFFI::CppOwner* m_owner_of_callbacks { nullptr };
};

AK::Duration duration_from_ffi(RustFFI::FfiDuration);
RustFFI::FfiDuration duration_to_ffi(AK::Duration);

}
