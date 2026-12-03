/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Debug.h>
#include <LibCore/EventLoop.h>
#include <LibMedia/PlaybackManager.h>
#include <LibMediaClient/Client.h>
#include <LibMediaClient/RemoteMediaStream.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaClient/RemoteSourceBuffer.h>

namespace MediaClient {

static Media::DecoderError media_server_gone_error()
{
    return Media::DecoderError::with_description(Media::DecoderErrorCategory::Unknown, "The media server is gone"sv);
}

NonnullOwnPtr<RemotePlaybackManager> RemotePlaybackManager::create(Audio::PlaybackGroupId audio_group, Media::PlaybackMode mode)
{
    auto client_or_error = Client::acquire();
    if (client_or_error.is_error()) {
        dbgln("MediaClient: Could not reach the media server for playback: {}", client_or_error.error());
        return create_without_media_server();
    }
    auto client = client_or_error.release_value();
    auto playback_manager = adopt_own(*new RemotePlaybackManager(client, client->allocate_id()));
    client->register_playback_manager({}, *playback_manager);
    client->async_create_playback_session(playback_manager->session_id(), audio_group, mode);
    if (mode == Media::PlaybackMode::Live) {
        // Live playback stays open for new sources, even when it has none.
        playback_manager->m_is_live = true;
        playback_manager->set_duration(AK::Duration::max());
    }
    return playback_manager;
}

NonnullOwnPtr<RemotePlaybackManager> RemotePlaybackManager::create_without_media_server()
{
    auto playback_manager = adopt_own(*new RemotePlaybackManager(nullptr, 0));
    // The owner installs its error handler after creation, so the failure reaches it from the event loop.
    Core::deferred_invoke([playback_manager = playback_manager->make_weak_ptr()] {
        if (playback_manager)
            playback_manager->handle_connection_lost();
    });
    return playback_manager;
}

RemotePlaybackManager::RemotePlaybackManager(RefPtr<Client> client, u64 session_id)
    : m_client(move(client))
    , m_session_id(session_id)
{
}

RemotePlaybackManager::~RemotePlaybackManager()
{
    for (auto& [id, source] : m_source_buffers)
        source.source_buffer->playback_manager_destroyed({});
    if (!m_client)
        return;
    m_client->unregister_playback_manager({}, *this);
    if (m_client->is_open())
        m_client->async_destroy_playback_session(m_session_id);
}

bool RemotePlaybackManager::has_reached_the_end() const
{
    // Live playback waits in Ended with no enabled tracks; the next enabled track resumes at the stopped clock.
    return state() == Media::PlaybackState::Ended && !m_is_live;
}

bool RemotePlaybackManager::can_send() const
{
    return m_client && m_client->is_open();
}

void RemotePlaybackManager::set_duration(AK::Duration duration)
{
    m_duration_is_set_by_owner = true;
    m_timeline.duration = duration;
    if (can_send())
        m_client->async_set_duration(m_session_id, duration);
    dispatch_seekable_ranges_change();
}

AK::Duration RemotePlaybackManager::current_time() const
{
    AK::Duration time;
    switch (state()) {
    case Media::PlaybackState::Ended:
        if (has_reached_the_end())
            return m_timeline.duration;
        if (m_time_reader.has_value())
            time = m_time_reader->current_time();
        break;
    case Media::PlaybackState::BeginningSeek:
    case Media::PlaybackState::Seeking:
        time = m_seek_timestamp;
        break;
    default:
        if (m_time_reader.has_value())
            time = m_time_reader->current_time();
        else
            time = m_seek_timestamp;
        break;
    }
    return min(time, m_timeline.duration);
}

Media::VideoSinkHandle RemotePlaybackManager::reserve_video_sink_handle(Media::Track const& track)
{
    auto handle = Media::allocate_video_sink_handle();
    m_video_sinks.set(handle, VideoSink { track });
    bool resume_ended_playback = !has_reached_the_end();
    advance_seek_request_id();
    if (can_send())
        m_client->async_reserve_video_sink(m_session_id, m_latest_seek_request_id, track, handle, resume_ended_playback);
    dispatch_buffered_ranges_change();
    return handle;
}

void RemotePlaybackManager::disable_video_sink_by_handle(Media::VideoSinkHandle handle)
{
    m_video_sinks.remove(handle);
    advance_seek_request_id();
    if (can_send())
        m_client->async_disable_video_sink(m_session_id, m_latest_seek_request_id, handle);
    dispatch_buffered_ranges_change();
}

void RemotePlaybackManager::set_video_sink_ticking(Media::VideoSinkHandle handle, bool ticking)
{
    if (can_send())
        m_client->async_set_video_sink_ticking(m_session_id, handle, ticking);
}

void RemotePlaybackManager::set_video_resize_handler(Media::VideoSinkHandle handle, Function<void(Gfx::Size<u32>)> handler)
{
    if (auto sink = m_video_sinks.get(handle); sink.has_value())
        sink->on_resize = move(handler);
}

void RemotePlaybackManager::enable_an_audio_track(Media::Track const& track)
{
    // Once the end has been observed here, the element is paused at the duration, so the server must not resume.
    bool resume_ended_playback = !has_reached_the_end();
    m_enabled_audio_tracks.set(track);
    advance_seek_request_id();
    if (can_send())
        m_client->async_set_audio_track_enabled(m_session_id, m_latest_seek_request_id, track, true, resume_ended_playback);
    dispatch_buffered_ranges_change();
}

void RemotePlaybackManager::disable_an_audio_track(Media::Track const& track)
{
    m_enabled_audio_tracks.remove(track);
    advance_seek_request_id();
    if (can_send())
        m_client->async_set_audio_track_enabled(m_session_id, m_latest_seek_request_id, track, false, false);
    dispatch_buffered_ranges_change();
}

NonnullRefPtr<RemotePlaybackManager::AddMediaSourcePromise> RemotePlaybackManager::add_media_source(RemoteMediaStream& stream)
{
    auto promise = AddMediaSourcePromise::construct();
    if (!can_send()) {
        promise->reject(media_server_gone_error());
        return promise;
    }
    m_pending_media_stream_sources.set(stream.id(), promise);
    m_client->async_add_media_stream_source(m_session_id, stream.id());
    return promise;
}

RemotePlaybackManager::LiveSource RemotePlaybackManager::add_live_audio_source(u32 sample_rate, u8 channel_count, Utf16String const& label)
{
    LiveSource live_source { m_next_live_source_id++, AddLiveSourcePromise::construct() };
    if (!can_send()) {
        live_source.track->reject(media_server_gone_error());
        return live_source;
    }
    m_pending_live_sources.set(live_source.id, live_source.track);
    m_client->async_add_live_audio_source(m_session_id, live_source.id, sample_rate, channel_count, label);
    return live_source;
}

RemotePlaybackManager::LiveSource RemotePlaybackManager::add_live_video_source(Utf16String const& label, Gfx::IntSize size)
{
    LiveSource live_source { m_next_live_source_id++, AddLiveSourcePromise::construct() };
    if (!can_send()) {
        live_source.track->reject(media_server_gone_error());
        return live_source;
    }
    m_pending_live_sources.set(live_source.id, live_source.track);
    m_client->async_add_live_video_source(m_session_id, live_source.id, label, size);
    return live_source;
}

void RemotePlaybackManager::add_to_live_audio_source(u64 source_id, MonotonicTime captured_at, ReadonlyBytes interleaved_samples)
{
    if (can_send())
        m_client->async_add_to_live_audio_source(m_session_id, source_id, captured_at, interleaved_samples);
}

void RemotePlaybackManager::add_to_live_video_source(u64 source_id, Media::CodecID codec_id, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes data)
{
    if (can_send())
        m_client->async_add_to_live_video_source(m_session_id, source_id, codec_id, is_keyframe, captured_at, data);
}

void RemotePlaybackManager::end_live_source(u64 source_id)
{
    if (can_send())
        m_client->async_end_live_source(m_session_id, source_id);
}

void RemotePlaybackManager::live_source_added(Badge<Client>, u64 source_id, Media::Track track)
{
    if (auto promise = m_pending_live_sources.take(source_id); promise.has_value())
        promise.value()->resolve(move(track));
}

void RemotePlaybackManager::live_source_failed(Badge<Client>, u64 source_id, Media::DecoderError error)
{
    if (auto promise = m_pending_live_sources.take(source_id); promise.has_value())
        promise.value()->reject(move(error));
}

void RemotePlaybackManager::live_source_keyframe_needed(Badge<Client>, u64 source_id)
{
    if (on_live_source_keyframe_needed)
        on_live_source_keyframe_needed(source_id);
}

void RemotePlaybackManager::start()
{
    // The state the server settles in before starting does not account for the start.
    advance_seek_request_id();
    if (can_send())
        m_client->async_start_playback(m_session_id, m_latest_seek_request_id);
}

void RemotePlaybackManager::play()
{
    if (can_send())
        m_client->async_play(m_session_id);
}

void RemotePlaybackManager::pause()
{
    if (can_send())
        m_client->async_pause(m_session_id);
}

void RemotePlaybackManager::seek(AK::Duration timestamp, Media::SeekMode mode)
{
    m_seek_timestamp = timestamp;
    advance_seek_request_id();
    m_request_id_of_latest_seek = m_latest_seek_request_id;
    dbgln_if(PLAYBACK_MANAGER_DEBUG, "RemotePlaybackManager({}): Requesting seek {} to {} ({}) in {}", m_session_id, m_latest_seek_request_id, timestamp, mode, state());
    if (can_send())
        m_client->async_seek(m_session_id, m_latest_seek_request_id, timestamp, mode);
    auto previous_state = state();
    m_seek_is_beginning = true;
    if (state() != previous_state)
        dispatch_state_change();
}

Media::PlaybackState RemotePlaybackManager::state() const
{
    // The server only reports a seek's state once it has decided that the seek goes ahead.
    if (m_seek_is_beginning && m_state != Media::PlaybackState::Seeking)
        return Media::PlaybackState::BeginningSeek;
    return m_state;
}

void RemotePlaybackManager::set_volume(double volume)
{
    if (can_send())
        m_client->async_set_volume(m_session_id, volume);
}

void RemotePlaybackManager::set_playback_rate(float rate)
{
    if (can_send())
        m_client->async_set_playback_rate(m_session_id, rate);
}

void RemotePlaybackManager::set_debug_info_reporter(Function<void(Media::PlaybackDebugInfo)> reporter)
{
    auto was_reporting = static_cast<bool>(m_debug_info_reporter);
    m_debug_info_reporter = move(reporter);
    auto reports = static_cast<bool>(m_debug_info_reporter);
    if (reports != was_reporting && can_send())
        m_client->async_set_playback_session_reports_debug_info(m_session_id, reports);
}

void RemotePlaybackManager::debug_info_reported(Badge<Client>, Media::PlaybackDebugInfo info)
{
    if (m_debug_info_reporter)
        m_debug_info_reporter(move(info));
}

void RemotePlaybackManager::set_audio_group(Audio::PlaybackGroupId audio_group)
{
    if (can_send())
        m_client->async_set_audio_group(m_session_id, audio_group);
}

bool RemotePlaybackManager::playback_state_is_settled() const
{
    if (!can_send())
        return true;
    // The server reports its state once it has applied each request.
    if (m_latest_reported_seek_request_id != m_latest_seek_request_id)
        return false;
    return m_server_playback_state_is_settled;
}

void RemotePlaybackManager::advance_seek_request_id()
{
    auto was_settled = playback_state_is_settled();
    m_latest_seek_request_id++;
    dispatch_playback_state_settled_change_if_changed(was_settled);
}

void RemotePlaybackManager::dispatch_playback_state_settled_change_if_changed(bool was_settled) const
{
    if (playback_state_is_settled() != was_settled && on_playback_state_settled_change)
        on_playback_state_settled_change();
}

void RemotePlaybackManager::dispatch_state_change() const
{
    if (on_playback_state_change)
        on_playback_state_change();
}

void RemotePlaybackManager::dispatch_buffered_ranges_change() const
{
    if (on_buffered_ranges_change)
        on_buffered_ranges_change();
    dispatch_seekable_ranges_change();
}

void RemotePlaybackManager::dispatch_seekable_ranges_change() const
{
    if (on_seekable_ranges_change)
        on_seekable_ranges_change();
}

bool RemotePlaybackManager::source_has_enabled_track(ReadonlySpan<Media::Track> audio_tracks, ReadonlySpan<Media::Track> video_tracks) const
{
    for (auto const& track : audio_tracks) {
        if (m_enabled_audio_tracks.contains(track))
            return true;
    }
    for (auto const& [handle, sink] : m_video_sinks) {
        if (video_tracks.contains_slow(sink.track))
            return true;
    }
    return false;
}

// The ranges are calculated here from the state of each source, so that enabling or disabling tracks and reaching the
// end of a source buffer's stream are reflected at once.
Vector<Media::CombinedScanState> RemotePlaybackManager::enabled_source_scan_states() const
{
    Vector<Media::CombinedScanState> enabled_sources;
    for (auto const& [stream_id, source] : m_media_stream_sources) {
        if (source_has_enabled_track(source.audio_tracks, source.video_tracks))
            enabled_sources.append(scan_state_for_enabled_tracks(source.scan_state, source.audio_tracks, source.video_tracks));
    }
    for (auto const& [source_buffer_id, source] : m_source_buffers) {
        if (source_has_enabled_track(source.audio_tracks, source.video_tracks))
            enabled_sources.append(scan_state_for_enabled_tracks(source.source_buffer->scan_state(), source.audio_tracks, source.video_tracks));
    }
    return enabled_sources;
}

Media::BufferedRanges RemotePlaybackManager::buffered_time_ranges() const
{
    return Media::PlaybackManager::buffered_time_ranges_of_sources(enabled_source_scan_states(), m_timeline);
}

Optional<Media::TimeRanges::Range> RemotePlaybackManager::seekable_time_ranges() const
{
    auto buffered = Media::DemuxerScanState::buffered_ranges_of_sources(enabled_source_scan_states());
    return Media::PlaybackManager::seekable_time_range(buffered.time_ranges, m_timeline);
}

void RemotePlaybackManager::set_live_seekable_range(Optional<Media::TimeRanges::Range> range)
{
    m_timeline.live_seekable_range = range;
    if (can_send())
        m_client->async_set_live_seekable_range(m_session_id, range);
    dispatch_seekable_ranges_change();
}

Media::CombinedScanState RemotePlaybackManager::scan_state_for_enabled_tracks(Media::DemuxerScanState const& state, ReadonlySpan<Media::Track> audio_tracks, ReadonlySpan<Media::Track> video_tracks) const
{
    return state.combined_scan_state([&](u64 identifier) {
        for (auto const& track : audio_tracks) {
            if (track.identifier() == identifier)
                return m_enabled_audio_tracks.contains(track);
        }
        for (auto const& track : video_tracks) {
            if (track.identifier() == identifier)
                return any_of(m_video_sinks, [&](auto const& entry) { return entry.value.track == track; });
        }
        return false;
    });
}

void RemotePlaybackManager::register_source_buffer(Badge<RemoteSourceBuffer>, RemoteSourceBuffer& source_buffer)
{
    m_source_buffers.set(source_buffer.id(), { .source_buffer = &source_buffer });
}

void RemotePlaybackManager::unregister_source_buffer(Badge<RemoteSourceBuffer>, RemoteSourceBuffer& source_buffer)
{
    m_source_buffers.remove(source_buffer.id());
}

RemoteSourceBuffer* RemotePlaybackManager::find_source_buffer(u64 source_buffer_id)
{
    auto source = m_source_buffers.get(source_buffer_id);
    if (!source.has_value())
        return nullptr;
    return source.value().source_buffer;
}

void RemotePlaybackManager::handle_connection_lost()
{
    auto was_settled = playback_state_is_settled();
    m_client = nullptr;
    dispatch_playback_state_settled_change_if_changed(was_settled);
    for (auto& [id, source] : m_source_buffers)
        source.source_buffer->connection_lost({});
    // The pending media sources can't be added anymore, and the sources already added can't play anymore.
    for (auto& [id, promise] : exchange(m_pending_live_sources, {}))
        promise->reject(media_server_gone_error());
    auto pending_media_stream_sources = move(m_pending_media_stream_sources);
    for (auto& [id, promise] : pending_media_stream_sources)
        promise->reject(media_server_gone_error());
    dispatch_error(media_server_gone_error());
}

void RemotePlaybackManager::dispatch_error(Media::DecoderError&& error)
{
    if (m_is_in_error_state)
        return;
    m_is_in_error_state = true;
    if (on_error)
        on_error(move(error));
}

void RemotePlaybackManager::clock_changed(Badge<Client>, Media::MediaTimeReader time_reader)
{
    m_time_reader = move(time_reader);
}

void RemotePlaybackManager::add_tracks_of_media_source(Vector<Media::Track> const& audio_tracks, Vector<Media::Track> const& video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position)
{
    m_audio_tracks.extend(audio_tracks);
    m_video_tracks.extend(video_tracks);
    // The server may name a preferred track that was removed here after it sent the tracks.
    if (!m_preferred_audio_track.has_value() && preferred_audio_track.has_value() && m_audio_tracks.contains_slow(preferred_audio_track.value()))
        m_preferred_audio_track = preferred_audio_track;
    if (!m_preferred_video_track.has_value() && preferred_video_track.has_value() && m_video_tracks.contains_slow(preferred_video_track.value()))
        m_preferred_video_track = preferred_video_track;
    m_start_time_realtime = start_time_realtime;
    m_timeline.earliest_possible_position = earliest_possible_position;
}

void RemotePlaybackManager::media_source_added(Badge<Client>, Optional<u64> stream_id, Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position, Media::DemuxerScanState scan_state)
{
    add_tracks_of_media_source(audio_tracks, video_tracks, move(preferred_audio_track), move(preferred_video_track), start_time_realtime, earliest_possible_position);

    // Sources the server added on its own, such as a live source, have no promise here.
    if (!stream_id.has_value())
        return;
    m_media_stream_sources.set(stream_id.value(), { audio_tracks, video_tracks, move(scan_state) });
    if (auto promise = m_pending_media_stream_sources.take(stream_id.value()); promise.has_value())
        promise.value()->resolve(AddedTracks { move(audio_tracks), move(video_tracks) });
}

void RemotePlaybackManager::source_buffer_media_source_added(Badge<Client>, u64 source_buffer_id, Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Optional<Media::Track> preferred_audio_track, Optional<Media::Track> preferred_video_track, Optional<AK::UnixDateTime> start_time_realtime, AK::Duration earliest_possible_position)
{
    auto maybe_source = m_source_buffers.get(source_buffer_id);
    if (!maybe_source.has_value() || maybe_source.value().is_removed)
        return;
    auto& source = maybe_source.value();
    add_tracks_of_media_source(audio_tracks, video_tracks, move(preferred_audio_track), move(preferred_video_track), start_time_realtime, earliest_possible_position);
    source.audio_tracks = move(audio_tracks);
    source.video_tracks = move(video_tracks);
    dispatch_buffered_ranges_change();
}

void RemotePlaybackManager::remove_media_source(RemoteSourceBuffer const& source_buffer)
{
    auto maybe_source = m_source_buffers.get(source_buffer.id());
    if (!maybe_source.has_value() || maybe_source.value().is_removed)
        return;
    auto& source = maybe_source.value();
    source.is_removed = true;

    auto remove_track = [&](auto& tracks, auto& preferred_track, Media::Track const& removed_track) {
        tracks.remove_first_matching([&](auto const& track) { return track == removed_track; });
        if (preferred_track == removed_track)
            preferred_track = {};
    };
    for (auto const& track : source.audio_tracks) {
        remove_track(m_audio_tracks, m_preferred_audio_track, track);
        m_enabled_audio_tracks.remove(track);
    }
    for (auto const& track : source.video_tracks) {
        remove_track(m_video_tracks, m_preferred_video_track, track);
        m_video_sinks.remove_all_matching([&](auto, auto const& sink) { return sink.track == track; });
    }
    source.audio_tracks.clear();
    source.video_tracks.clear();

    advance_seek_request_id();
    if (can_send())
        m_client->async_remove_source_buffer_media_source(m_session_id, m_latest_seek_request_id, source_buffer.id());
    dispatch_buffered_ranges_change();
}

void RemotePlaybackManager::media_stream_source_failed(Badge<Client>, u64 stream_id, Media::DecoderError error)
{
    if (auto promise = m_pending_media_stream_sources.take(stream_id); promise.has_value())
        promise.value()->reject(move(error));
}

void RemotePlaybackManager::duration_changed(Badge<Client>, AK::Duration duration)
{
    // A demuxed duration reported before the server saw the owner's must not replace it.
    if (m_duration_is_set_by_owner)
        return;
    m_timeline.duration = duration;
    if (on_duration_change)
        on_duration_change(duration);
    dispatch_seekable_ranges_change();
}

void RemotePlaybackManager::seek_decided(Badge<Client>, u64 seek_request_id, Media::SeekDecision decision)
{
    if (seek_request_id != m_request_id_of_latest_seek)
        return;
    // The server never left the state it was in for a skipped seek.
    if (decision == Media::SeekDecision::Skip)
        m_seek_is_beginning = false;
    if (on_seek_decided)
        on_seek_decided(decision);
}

void RemotePlaybackManager::state_changed(Badge<Client>, u64 applied_seek_request_id, Media::PlaybackState state, bool is_playing, Media::AvailableData available_data, bool server_playback_state_is_settled, AK::Duration current_time)
{
    if (applied_seek_request_id != m_latest_seek_request_id) {
        dbgln_if(PLAYBACK_MANAGER_DEBUG, "RemotePlaybackManager({}): Dropping {} reported after seek {}, latest is {}", m_session_id, state, applied_seek_request_id, m_latest_seek_request_id);
        return;
    }
    dbgln_if(PLAYBACK_MANAGER_DEBUG, "RemotePlaybackManager({}): Server reports {} playing={} available={} settled={} time={} (mirror was {})", m_session_id, state, is_playing, to_underlying(available_data), server_playback_state_is_settled, current_time, this->state());
    if (state == Media::PlaybackState::Seeking)
        m_seek_timestamp = current_time;
    auto was_settled = playback_state_is_settled();
    m_latest_reported_seek_request_id = applied_seek_request_id;
    m_server_playback_state_is_settled = server_playback_state_is_settled;
    m_is_playing = is_playing;
    m_available_data = available_data;
    dispatch_playback_state_settled_change_if_changed(was_settled);
    auto previous_state = this->state();
    m_seek_is_beginning = false;
    m_state = state;
    if (this->state() != previous_state)
        dispatch_state_change();
}

void RemotePlaybackManager::media_stream_scan_state_changed(Badge<Client>, u64 stream_id, Media::DemuxerScanState scan_state)
{
    auto source = m_media_stream_sources.get(stream_id);
    if (!source.has_value())
        return;
    source.value().scan_state = move(scan_state);
    dispatch_buffered_ranges_change();
}

void RemotePlaybackManager::error(Badge<Client>, Media::DecoderError error)
{
    dispatch_error(move(error));
}

void RemotePlaybackManager::video_resized(Badge<Client>, Media::VideoSinkHandle handle, Gfx::Size<u32> size)
{
    auto sink = m_video_sinks.get(handle);
    if (sink.has_value() && sink->on_resize)
        sink->on_resize(size);
}

void RemotePlaybackManager::source_buffer_duration_received(Badge<Client>, u64 source_buffer_id, double duration)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->duration_received({}, duration);
}

void RemotePlaybackManager::source_buffer_first_initialization_segment_received(Badge<Client>, u64 source_buffer_id, Vector<Media::Track> const& audio_tracks, Vector<Media::Track> const& video_tracks, Vector<Media::Track> const& text_tracks)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->first_initialization_segment_received({}, audio_tracks, video_tracks, text_tracks);
}

void RemotePlaybackManager::source_buffer_coded_frames_processed(Badge<Client>, u64 source_buffer_id, AK::Duration group_end_timestamp)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->coded_frames_processed({}, group_end_timestamp);
}

void RemotePlaybackManager::source_buffer_append_completed(Badge<Client>, u64 source_buffer_id, u64 append_generation, Media::MediaSourceExtensions::PublishedState state)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->append_completed({}, append_generation, move(state));
}

void RemotePlaybackManager::source_buffer_append_failed(Badge<Client>, u64 source_buffer_id, u64 append_generation, Media::MediaSourceExtensions::PublishedState state)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->append_failed({}, append_generation, move(state));
}

void RemotePlaybackManager::source_buffer_removal_completed(Badge<Client>, u64 source_buffer_id, Media::MediaSourceExtensions::PublishedState state)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->removal_completed({}, move(state));
}

}
