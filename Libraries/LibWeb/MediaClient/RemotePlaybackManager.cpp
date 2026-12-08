/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibIPC/Decoder.h>
#include <LibMedia/PlaybackDebugInfo.h>
#include <LibWeb/MediaClient/RemoteLiveSource.h>
#include <LibWeb/MediaClient/RemoteMediaStream.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

namespace MediaClient {

AK::Duration duration_from_ffi(RustFFI::FfiDuration duration)
{
    return AK::Duration::maybe_from_seconds_and_nanoseconds(duration.seconds, duration.nanoseconds).value_or(AK::Duration::zero());
}

RustFFI::FfiDuration duration_to_ffi(AK::Duration duration)
{
    auto seconds = duration.to_seconds();
    auto nanoseconds = (duration - AK::Duration::from_seconds(seconds)).to_nanoseconds();
    if (nanoseconds < 0) {
        seconds--;
        nanoseconds += 1'000'000'000;
    }
    return { .seconds = seconds, .nanoseconds = static_cast<u32>(nanoseconds) };
}

static Vector<Track> tracks_from_list(RustFFI::TrackList const& list)
{
    Vector<Track> tracks;
    auto length = RustFFI::media_client_track_list_length(&list);
    tracks.ensure_capacity(length);
    for (size_t i = 0; i < length; ++i)
        tracks.unchecked_append(Track::copy_of(*RustFFI::media_client_track_list_at(&list, i)));
    return tracks;
}

static Vector<Track> adopt_track_list(RustFFI::TrackList* list)
{
    auto tracks = tracks_from_list(*list);
    RustFFI::media_client_track_list_destroy(list);
    return tracks;
}

static Optional<Track> adopt_optional_track(RustFFI::Track* track)
{
    if (!track)
        return {};
    return Track::adopt(track);
}

static RemotePlaybackManager& owner_of(void* self)
{
    return *static_cast<RemotePlaybackManager*>(self);
}

NonnullOwnPtr<RemotePlaybackManager> RemotePlaybackManager::create(Audio::PlaybackGroupId audio_group, PlaybackMode mode)
{
    return adopt_own(*new RemotePlaybackManager(RustFFI::media_client_playback_manager_create(audio_group.value(), mode)));
}

NonnullOwnPtr<RemotePlaybackManager> RemotePlaybackManager::create_without_media_server()
{
    return adopt_own(*new RemotePlaybackManager(RustFFI::media_client_playback_manager_create_without_media_server()));
}

RemotePlaybackManager::RemotePlaybackManager(RustFFI::RemotePlaybackManager const* playback_manager)
    : m_playback_manager(playback_manager)
{
    m_owner_of_callbacks = RustFFI::media_client_playback_manager_set_callbacks(m_playback_manager,
        {
            .owner = this,
            .playback_state_changed = [](void* self) {
                if (auto& callback = owner_of(self).on_playback_state_change)
                    callback(); },
            .playback_state_settled_changed = [](void* self) {
                if (auto& callback = owner_of(self).on_playback_state_settled_change)
                    callback(); },
            .duration_changed = [](void* self, RustFFI::FfiDuration duration) {
                if (auto& callback = owner_of(self).on_duration_change)
                    callback(duration_from_ffi(duration)); },
            .buffered_ranges_changed = [](void* self) {
                if (auto& callback = owner_of(self).on_buffered_ranges_change)
                    callback(); },
            .seek_decided = [](void* self, SeekDecision decision) {
                if (auto& callback = owner_of(self).on_seek_decided)
                    callback(decision); },
            .seekable_ranges_changed = [](void* self) {
                if (auto& callback = owner_of(self).on_seekable_ranges_change)
                    callback(); },
            .error = [](void* self, RustFFI::FfiDecoderError error) {
                if (auto& callback = owner_of(self).on_error)
                    callback(DecoderError::from_ffi(error)); },
        });
}

RemotePlaybackManager::~RemotePlaybackManager()
{
    RustFFI::media_client_forget_owner(m_owner_of_callbacks);
    RustFFI::media_client_playback_manager_destroy(m_playback_manager);
}

AK::Duration RemotePlaybackManager::duration() const
{
    return duration_from_ffi(RustFFI::media_client_playback_manager_duration(m_playback_manager));
}

void RemotePlaybackManager::set_duration(AK::Duration duration)
{
    RustFFI::media_client_playback_manager_set_duration(m_playback_manager, duration_to_ffi(duration));
}

AK::Duration RemotePlaybackManager::current_time() const
{
    return duration_from_ffi(RustFFI::media_client_playback_manager_current_time(m_playback_manager));
}

Optional<AK::UnixDateTime> RemotePlaybackManager::start_time_realtime() const
{
    i64 nanoseconds_since_epoch = 0;
    if (!RustFFI::media_client_playback_manager_start_time_realtime(m_playback_manager, &nanoseconds_since_epoch))
        return {};
    return AK::UnixDateTime::from_nanoseconds_since_epoch(nanoseconds_since_epoch);
}

AK::Duration RemotePlaybackManager::earliest_possible_position() const
{
    return duration_from_ffi(RustFFI::media_client_playback_manager_earliest_possible_position(m_playback_manager));
}

Vector<Track> RemotePlaybackManager::video_tracks() const
{
    return adopt_track_list(RustFFI::media_client_playback_manager_video_tracks(m_playback_manager));
}

Vector<Track> RemotePlaybackManager::audio_tracks() const
{
    return adopt_track_list(RustFFI::media_client_playback_manager_audio_tracks(m_playback_manager));
}

Optional<Track> RemotePlaybackManager::preferred_video_track() const
{
    return adopt_optional_track(RustFFI::media_client_playback_manager_preferred_video_track(m_playback_manager));
}

Optional<Track> RemotePlaybackManager::preferred_audio_track() const
{
    return adopt_optional_track(RustFFI::media_client_playback_manager_preferred_audio_track(m_playback_manager));
}

Compositing::VideoSinkHandle RemotePlaybackManager::reserve_video_sink_handle(Track const& track)
{
    return Compositing::VideoSinkHandle { RustFFI::media_client_playback_manager_reserve_video_sink_handle(m_playback_manager, &track.rust_track()) };
}

void RemotePlaybackManager::disable_video_sink_by_handle(Compositing::VideoSinkHandle handle)
{
    RustFFI::media_client_playback_manager_disable_video_sink_by_handle(m_playback_manager, handle.value());
}

void RemotePlaybackManager::set_video_sink_ticking(Compositing::VideoSinkHandle handle, bool ticking)
{
    RustFFI::media_client_playback_manager_set_video_sink_ticking(m_playback_manager, handle.value(), ticking);
}

void RemotePlaybackManager::set_video_resize_handler(Compositing::VideoSinkHandle handle, Function<void(Gfx::Size<u32>)> handler)
{
    using Handler = Function<void(Gfx::Size<u32>)>;
    auto* context = handler ? new Handler(move(handler)) : nullptr;
    RustFFI::media_client_playback_manager_set_video_resize_handler(
        m_playback_manager, handle.value(), context,
        [](void* context, u32 width, u32 height) { (*static_cast<Handler*>(context))(Gfx::Size<u32> { width, height }); },
        [](void* context) { delete static_cast<Handler*>(context); });
}

void RemotePlaybackManager::enable_an_audio_track(Track const& track)
{
    RustFFI::media_client_playback_manager_enable_an_audio_track(m_playback_manager, &track.rust_track());
}

void RemotePlaybackManager::disable_an_audio_track(Track const& track)
{
    RustFFI::media_client_playback_manager_disable_an_audio_track(m_playback_manager, &track.rust_track());
}

NonnullRefPtr<RemotePlaybackManager::AddMediaSourcePromise> RemotePlaybackManager::add_media_source(RemoteMediaStream& stream)
{
    auto promise = AddMediaSourcePromise::construct();
    struct Context {
        AK_ALLOC_WITH_KMALLOC;

        NonnullRefPtr<AddMediaSourcePromise> promise;
    };
    RustFFI::media_client_playback_manager_add_media_source(
        m_playback_manager, &stream.rust_media_stream(), new Context { promise },
        [](void* context, RustFFI::TrackList const* audio_tracks, RustFFI::TrackList const* video_tracks) {
            static_cast<Context*>(context)->promise->resolve(AddedTracks { tracks_from_list(*audio_tracks), tracks_from_list(*video_tracks) });
        },
        [](void* context, RustFFI::FfiDecoderError error) {
            static_cast<Context*>(context)->promise->reject(DecoderError::from_ffi(error));
        },
        [](void* context) { delete static_cast<Context*>(context); });
    return promise;
}

void RemotePlaybackManager::remove_media_source(RemoteLiveSource const& source)
{
    RustFFI::media_client_playback_manager_remove_live_source(m_playback_manager, &source.rust_live_source());
}

void RemotePlaybackManager::start()
{
    RustFFI::media_client_playback_manager_start(m_playback_manager);
}

void RemotePlaybackManager::play()
{
    RustFFI::media_client_playback_manager_play(m_playback_manager);
}

void RemotePlaybackManager::pause()
{
    RustFFI::media_client_playback_manager_pause(m_playback_manager);
}

void RemotePlaybackManager::seek(AK::Duration timestamp, SeekMode mode)
{
    RustFFI::media_client_playback_manager_seek(m_playback_manager, duration_to_ffi(timestamp), mode);
}

bool RemotePlaybackManager::is_playing() const
{
    return RustFFI::media_client_playback_manager_is_playing(m_playback_manager);
}

PlaybackState RemotePlaybackManager::state() const
{
    return RustFFI::media_client_playback_manager_state(m_playback_manager);
}

AvailableData RemotePlaybackManager::available_data() const
{
    return RustFFI::media_client_playback_manager_available_data(m_playback_manager);
}

bool RemotePlaybackManager::knows_where_latest_seek_landed() const
{
    return RustFFI::media_client_playback_manager_knows_where_latest_seek_landed(m_playback_manager);
}

bool RemotePlaybackManager::playback_state_is_settled() const
{
    return RustFFI::media_client_playback_manager_playback_state_is_settled(m_playback_manager);
}

BufferedRanges RemotePlaybackManager::buffered_time_ranges() const
{
    BufferedRanges buffered;
    buffered.resource_is_complete = RustFFI::media_client_playback_manager_buffered_time_ranges(m_playback_manager, &buffered.time_ranges, [](void* ranges, RustFFI::FfiDuration start, RustFFI::FfiDuration end) {
        static_cast<TimeRanges*>(ranges)->append({ duration_from_ffi(start), duration_from_ffi(end) });
    });
    return buffered;
}

Optional<TimeRange> RemotePlaybackManager::buffered_range_at_or_after(AK::Duration point) const
{
    RustFFI::FfiDuration start {};
    RustFFI::FfiDuration end {};
    if (!RustFFI::media_client_playback_manager_buffered_range_at_or_after(m_playback_manager, duration_to_ffi(point), &start, &end))
        return {};
    return TimeRange { duration_from_ffi(start), duration_from_ffi(end) };
}

Optional<TimeRange> RemotePlaybackManager::seekable_time_ranges() const
{
    RustFFI::FfiDuration start {};
    RustFFI::FfiDuration end {};
    if (!RustFFI::media_client_playback_manager_seekable_time_ranges(m_playback_manager, &start, &end))
        return {};
    return TimeRange { duration_from_ffi(start), duration_from_ffi(end) };
}

void RemotePlaybackManager::set_volume(double volume)
{
    RustFFI::media_client_playback_manager_set_volume(m_playback_manager, volume);
}

void RemotePlaybackManager::set_playback_rate(float rate)
{
    RustFFI::media_client_playback_manager_set_playback_rate(m_playback_manager, rate);
}

void RemotePlaybackManager::set_debug_info_reporter(Function<void(Media::PlaybackDebugInfo)> reporter)
{
    using Reporter = Function<void(Media::PlaybackDebugInfo)>;
    auto* context = reporter ? new Reporter(move(reporter)) : nullptr;
    RustFFI::media_client_playback_manager_set_debug_info_reporter(
        m_playback_manager, context,
        [](void* context, ReadonlyBytes encoded_info) {
            FixedMemoryStream stream { encoded_info };
            Queue<IPC::Attachment> attachments;
            IPC::Decoder decoder { stream, attachments };
            auto info = decoder.decode<Media::PlaybackDebugInfo>();
            if (info.is_error()) {
                dbgln("MediaClient: Dropping debug info that does not decode: {}", info.error());
                return;
            }
            (*static_cast<Reporter*>(context))(info.release_value());
        },
        [](void* context) { delete static_cast<Reporter*>(context); });
}

void RemotePlaybackManager::set_audio_group(Audio::PlaybackGroupId audio_group)
{
    RustFFI::media_client_playback_manager_set_audio_group(m_playback_manager, audio_group.value());
}

}
