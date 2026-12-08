/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/SharedMemoryValue.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibAudio/PlaybackGroupId.h>
#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibCore/Promise.h>
#include <LibGfx/Size.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/Forward.h>
#include <LibWeb/MediaClient/RustFFI.h>
#include <LibWeb/MediaClient/Track.h>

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

// A report of how a playback decodes and plays its media, which the client in Rust describes.
class WEB_API PlaybackDebugInfo : public RefCounted<PlaybackDebugInfo> {
    AK_MAKE_NONCOPYABLE(PlaybackDebugInfo);
    AK_MAKE_NONMOVABLE(PlaybackDebugInfo);

public:
    // Takes the report over.
    static NonnullRefPtr<PlaybackDebugInfo> adopt(RustFFI::PlaybackDebugInfo*);
    ~PlaybackDebugInfo();

    RustFFI::PlaybackDebugInfo const& rust_info() const { return *m_info; }

private:
    explicit PlaybackDebugInfo(RustFFI::PlaybackDebugInfo* info)
        : m_info(info)
    {
    }

    RustFFI::PlaybackDebugInfo* m_info { nullptr };
};

// A reference to a playback manager, which is let go of as this is destroyed unless it is leaked first.
class WEB_API OwnedRemotePlaybackManager {
    AK_MAKE_NONCOPYABLE(OwnedRemotePlaybackManager);

public:
    // The audio plays as part of the group.
    static OwnedRemotePlaybackManager create(Audio::PlaybackGroupId audio_group, PlaybackMode = PlaybackMode::Default);

    OwnedRemotePlaybackManager(OwnedRemotePlaybackManager&& other)
        : m_playback_manager(exchange(other.m_playback_manager, nullptr))
    {
    }
    ~OwnedRemotePlaybackManager();

    RustFFI::RemotePlaybackManager const* leak() { return exchange(m_playback_manager, nullptr); }

private:
    explicit OwnedRemotePlaybackManager(RustFFI::RemotePlaybackManager const* playback_manager)
        : m_playback_manager(playback_manager)
    {
    }

    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
};

// The renderer's face of a playback session in the media server, which the client in Rust mirrors. This borrows a
// playback manager that something else holds.
class WEB_API RemotePlaybackManager {
public:
    explicit RemotePlaybackManager(RustFFI::RemotePlaybackManager const& playback_manager)
        : m_playback_manager(&playback_manager)
    {
    }

    RustFFI::RemotePlaybackManager const& rust_playback_manager() const { return *m_playback_manager; }

    AK::Duration current_time() const;

    Vector<Track> video_tracks() const;
    Vector<Track> audio_tracks() const;
    Optional<Track> preferred_video_track() const;
    Optional<Track> preferred_audio_track() const;

    Compositing::VideoSinkHandle reserve_video_sink_handle(u64 video_track_identifier) const;
    void disable_video_sink_by_handle(Compositing::VideoSinkHandle) const;
    void set_video_sink_ticking(Compositing::VideoSinkHandle, bool) const;
    void set_video_resize_handler(Compositing::VideoSinkHandle, Function<void(Gfx::Size<u32>)>) const;

    void enable_an_audio_track(u64 track_identifier) const;
    void disable_an_audio_track(u64 track_identifier) const;

    struct AddedTracks {
        Vector<Track> audio_tracks;
        Vector<Track> video_tracks;
    };
    using AddMediaSourcePromise = Core::Promise<AddedTracks, DecoderError>;
    NonnullRefPtr<AddMediaSourcePromise> add_media_source(RemoteMediaStream&) const;
    void remove_media_source(RemoteLiveSource const&) const;

    void start() const;

    bool is_playing() const;
    PlaybackState state() const;
    BufferedRanges buffered_time_ranges() const;

    void set_volume(double) const;
    void set_playback_rate(float) const;

    // While a reporter is set, the server describes the playback to it at an interval.
    void set_debug_info_reporter(Function<void(NonnullRefPtr<PlaybackDebugInfo>)>) const;
    void set_audio_group(Audio::PlaybackGroupId) const;

private:
    RustFFI::RemotePlaybackManager const* m_playback_manager { nullptr };
};

AK::Duration duration_from_ffi(AK::SharedMemoryCodec<AK::Duration>::Representation);

}
