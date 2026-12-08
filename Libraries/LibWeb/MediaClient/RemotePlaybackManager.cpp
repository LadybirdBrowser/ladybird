/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/RemoteLiveSource.h>
#include <LibWeb/MediaClient/RemoteMediaStream.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

AK::Duration duration_from_ffi(AK::SharedMemoryCodec<AK::Duration>::Representation duration)
{
    return AK::SharedMemoryCodec<AK::Duration>::decode(duration).value_or(AK::Duration::zero());
}

static Vector<Track> tracks_from_ffi(ReadonlySpan<RustFFI::FfiTrack> ffi_tracks)
{
    Vector<Track> tracks;
    tracks.ensure_capacity(ffi_tracks.size());
    for (auto const& track : ffi_tracks)
        tracks.unchecked_append(Track::from_ffi(track));
    return tracks;
}

static Vector<Track> tracks_of_type(RustFFI::RemotePlaybackManager const* playback_manager, TrackType type)
{
    Vector<Track> tracks;
    RustFFI::media_client_playback_manager_describe_tracks(playback_manager, type, &tracks, [](void* tracks, ReadonlySpan<RustFFI::FfiTrack> ffi_tracks) {
        *static_cast<Vector<Track>*>(tracks) = tracks_from_ffi(ffi_tracks);
    });
    return tracks;
}

static Optional<Track> preferred_track_of_type(RustFFI::RemotePlaybackManager const* playback_manager, TrackType type)
{
    Optional<Track> track;
    RustFFI::media_client_playback_manager_describe_preferred_track(playback_manager, type, &track, [](void* track, RustFFI::FfiTrack const* ffi_track) {
        *static_cast<Optional<Track>*>(track) = Track::from_ffi(*ffi_track);
    });
    return track;
}

OwnedRemotePlaybackManager OwnedRemotePlaybackManager::create(Audio::PlaybackGroupId audio_group, PlaybackMode mode)
{
    return OwnedRemotePlaybackManager(RustFFI::media_client_playback_manager_create(audio_group.value(), mode));
}

OwnedRemotePlaybackManager::~OwnedRemotePlaybackManager()
{
    if (m_playback_manager)
        RustFFI::media_client_playback_manager_destroy(m_playback_manager);
}

AK::Duration RemotePlaybackManager::current_time() const
{
    AK::SharedMemoryCodec<AK::Duration>::Representation current_time;
    RustFFI::media_client_playback_manager_current_time(m_playback_manager, &current_time);
    return duration_from_ffi(current_time);
}

Vector<Track> RemotePlaybackManager::video_tracks() const
{
    return tracks_of_type(m_playback_manager, TrackType::Video);
}

Vector<Track> RemotePlaybackManager::audio_tracks() const
{
    return tracks_of_type(m_playback_manager, TrackType::Audio);
}

Optional<Track> RemotePlaybackManager::preferred_video_track() const
{
    return preferred_track_of_type(m_playback_manager, TrackType::Video);
}

Optional<Track> RemotePlaybackManager::preferred_audio_track() const
{
    return preferred_track_of_type(m_playback_manager, TrackType::Audio);
}

Compositing::VideoSinkHandle RemotePlaybackManager::reserve_video_sink_handle(u64 video_track_identifier) const
{
    return Compositing::VideoSinkHandle { RustFFI::media_client_playback_manager_reserve_video_sink_handle(m_playback_manager, video_track_identifier) };
}

void RemotePlaybackManager::disable_video_sink_by_handle(Compositing::VideoSinkHandle handle) const
{
    RustFFI::media_client_playback_manager_disable_video_sink_by_handle(m_playback_manager, handle.value());
}

void RemotePlaybackManager::set_video_sink_ticking(Compositing::VideoSinkHandle handle, bool ticking) const
{
    RustFFI::media_client_playback_manager_set_video_sink_ticking(m_playback_manager, handle.value(), ticking);
}

void RemotePlaybackManager::set_video_resize_handler(Compositing::VideoSinkHandle handle, Function<void(Gfx::Size<u32>)> handler) const
{
    using Handler = Function<void(Gfx::Size<u32>)>;
    auto* context = handler ? new Handler(move(handler)) : nullptr;
    RustFFI::media_client_playback_manager_set_video_resize_handler(
        m_playback_manager, handle.value(), context,
        [](void* context, u32 width, u32 height) { (*static_cast<Handler*>(context))(Gfx::Size<u32> { width, height }); },
        [](void* context) { delete static_cast<Handler*>(context); });
}

void RemotePlaybackManager::enable_an_audio_track(u64 track_identifier) const
{
    RustFFI::media_client_playback_manager_enable_an_audio_track(m_playback_manager, track_identifier);
}

void RemotePlaybackManager::disable_an_audio_track(u64 track_identifier) const
{
    RustFFI::media_client_playback_manager_disable_an_audio_track(m_playback_manager, track_identifier);
}

NonnullRefPtr<RemotePlaybackManager::AddMediaSourcePromise> RemotePlaybackManager::add_media_source(RemoteMediaStream& stream) const
{
    auto promise = AddMediaSourcePromise::construct();
    struct Context {
        AK_ALLOC_WITH_KMALLOC;

        NonnullRefPtr<AddMediaSourcePromise> promise;
    };
    RustFFI::media_client_playback_manager_add_media_source(
        m_playback_manager, &stream.rust_media_stream(), new Context { promise },
        [](void* context, ReadonlySpan<RustFFI::FfiTrack> audio_tracks, ReadonlySpan<RustFFI::FfiTrack> video_tracks) {
            static_cast<Context*>(context)->promise->resolve(AddedTracks { tracks_from_ffi(audio_tracks), tracks_from_ffi(video_tracks) });
        },
        [](void* context, RustFFI::FfiDecoderError error) {
            static_cast<Context*>(context)->promise->reject(DecoderError::from_ffi(error));
        },
        [](void* context) { delete static_cast<Context*>(context); });
    return promise;
}

void RemotePlaybackManager::remove_media_source(RemoteLiveSource const& source) const
{
    RustFFI::media_client_playback_manager_remove_live_source(m_playback_manager, &source.rust_live_source());
}

void RemotePlaybackManager::start() const
{
    RustFFI::media_client_playback_manager_start(m_playback_manager);
}

bool RemotePlaybackManager::is_playing() const
{
    return RustFFI::media_client_playback_manager_is_playing(m_playback_manager);
}

PlaybackState RemotePlaybackManager::state() const
{
    return RustFFI::media_client_playback_manager_state(m_playback_manager);
}

BufferedRanges RemotePlaybackManager::buffered_time_ranges() const
{
    BufferedRanges buffered;
    buffered.resource_is_complete = RustFFI::media_client_playback_manager_buffered_time_ranges(m_playback_manager, &buffered.time_ranges, [](void* ranges, AK::SharedMemoryCodec<AK::Duration>::Representation start, AK::SharedMemoryCodec<AK::Duration>::Representation end) {
        static_cast<TimeRanges*>(ranges)->append({ duration_from_ffi(start), duration_from_ffi(end) });
    });
    return buffered;
}

void RemotePlaybackManager::set_volume(double volume) const
{
    RustFFI::media_client_playback_manager_set_volume(m_playback_manager, volume);
}

void RemotePlaybackManager::set_playback_rate(float rate) const
{
    RustFFI::media_client_playback_manager_set_playback_rate(m_playback_manager, rate);
}

NonnullRefPtr<PlaybackDebugInfo> PlaybackDebugInfo::adopt(RustFFI::PlaybackDebugInfo* info)
{
    VERIFY(info);
    return adopt_ref(*new PlaybackDebugInfo(info));
}

PlaybackDebugInfo::~PlaybackDebugInfo()
{
    RustFFI::media_client_playback_debug_info_destroy(m_info);
}

void RemotePlaybackManager::set_debug_info_reporter(Function<void(NonnullRefPtr<PlaybackDebugInfo>)> reporter) const
{
    using Reporter = Function<void(NonnullRefPtr<PlaybackDebugInfo>)>;
    auto* context = reporter ? new Reporter(move(reporter)) : nullptr;
    RustFFI::media_client_playback_manager_set_debug_info_reporter(
        m_playback_manager, context,
        [](void* context, RustFFI::PlaybackDebugInfo* info) {
            (*static_cast<Reporter*>(context))(PlaybackDebugInfo::adopt(info));
        },
        [](void* context) { delete static_cast<Reporter*>(context); });
}

void RemotePlaybackManager::set_audio_group(Audio::PlaybackGroupId audio_group) const
{
    RustFFI::media_client_playback_manager_set_audio_group(m_playback_manager, audio_group.value());
}

}
