/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibAudio/OutputSession.h>
#include <LibMedia/MediaSourceExtensions/ISOBMFFByteStreamParser.h>
#include <LibMedia/MediaSourceExtensions/SourceBufferDemuxer.h>
#include <LibMedia/MediaSourceExtensions/WebMByteStreamParser.h>
#include <LibMedia/Sinks/AudioOutputFactory.h>
#include <MediaServer/ConnectionFromClient.h>
#include <MediaServer/PlaybackSession.h>

namespace MediaServer {

namespace Commands = Media::MediaSourceExtensions::Commands;

PlaybackSession::PlaybackSession(ConnectionFromClient& connection, u64 id, Audio::PlaybackGroupId audio_group, Media::PlaybackMode mode)
    : m_connection(connection)
    , m_id(id)
    , m_audio_output_session(Audio::OutputSession::create(audio_group))
    , m_manager(Media::PlaybackManager::create(Media::AudioOutputFactory::create(m_audio_output_session), mode))
{
    m_manager->on_playback_state_change = [this] {
        report_playback_state();
    };
    m_manager->on_playback_state_settled_change = [this] {
        // A state change in the same pipeline update may already have reported it.
        if (m_manager->playback_state_is_settled() != m_reported_playback_state_is_settled)
            report_playback_state();
    };
    m_manager->on_duration_change = [this](AK::Duration duration) {
        m_connection.async_playback_session_duration_changed(m_id, duration);
    };
    m_manager->on_buffered_ranges_change = [this] {
        report_media_stream_scan_states();
    };
    m_manager->on_seek_decided = [this](Media::SeekDecision decision) {
        m_connection.async_playback_session_seek_decided(m_id, m_applied_seek_request_id, decision);
    };
    m_manager->on_error = [this](Media::DecoderError&& error) {
        m_connection.async_playback_session_error(m_id, move(error));
    };
    m_manager->set_host_hooks({
        .on_clock_changed = [this](Media::MediaTimeReader const& time_reader) { m_connection.async_playback_session_clock_changed(m_id, time_reader); },
    });

    m_connection.async_playback_session_clock_changed(m_id, m_manager->time_reader());
}

static void stop_live_source(Media::LiveDemuxer& live_source)
{
    // The decoding threads may hold on to the source for a while longer.
    live_source.on_keyframe_needed = nullptr;
    live_source.end();
}

PlaybackSession::~PlaybackSession()
{
    // Ending the sources also lets go of a playback still waiting to learn what one of them holds.
    for (auto& [_, live_source] : m_live_sources)
        stop_live_source(live_source);
}

// What a renderer could plausibly have to play at once, with room to spare.
static constexpr size_t MAXIMUM_LIVE_SOURCES = 64;

void PlaybackSession::add_live_source(u64 source_id, NonnullRefPtr<Media::LiveDemuxer> live_source)
{
    if (m_live_sources.contains(source_id)) {
        m_connection.did_misbehave("Duplicate live source ID");
        return;
    }
    if (m_live_sources.size() >= MAXIMUM_LIVE_SOURCES) {
        m_connection.did_misbehave("Too many live sources");
        return;
    }
    if (m_manager->mode() != Media::PlaybackMode::Live) {
        m_connection.did_misbehave("Live source for a playback that isn't live");
        return;
    }
    m_live_sources.set(source_id, live_source);
    m_manager->add_live_source(live_source)
        ->when_resolved([this, source_id](Media::PlaybackManager::AddedTracks& added_tracks) {
            auto track = added_tracks.audio_tracks.is_empty() ? added_tracks.video_tracks.first() : added_tracks.audio_tracks.first();
            m_connection.async_playback_session_live_source_added(m_id, source_id, move(track));
        })
        .when_rejected([this, source_id, live_source](Media::DecoderError& error) {
            // The renderer may have removed this source and added another with the same ID since.
            auto current_source = m_live_sources.get(source_id);
            if (current_source.has_value() && current_source.value() == live_source.ptr())
                stop_live_source(live_source);
            m_connection.async_playback_session_live_source_failed(m_id, source_id, move(error));
        });
}

void PlaybackSession::add_live_audio_source(u64 source_id, Audio::SampleSpecification sample_specification, Utf16String const& label)
{
    add_live_source(source_id, Media::LiveDemuxer::create_for_audio(source_id, sample_specification, label));
}

void PlaybackSession::add_live_video_source(u64 source_id, Utf16String const& label)
{
    auto live_source = Media::LiveDemuxer::create_for_video(source_id, label);
    live_source->on_keyframe_needed = [this, source_id] {
        m_connection.async_playback_session_live_source_keyframe_needed(m_id, source_id);
    };
    add_live_source(source_id, move(live_source));
}

void PlaybackSession::add_to_live_audio_source(u64 source_id, MonotonicTime captured_at, ReadonlyBytes interleaved_samples)
{
    auto live_source = m_live_sources.get(source_id);
    if (!live_source.has_value() || live_source.value()->track().type() != Media::TrackType::Audio)
        return;
    live_source.value()->push_audio(interleaved_samples, captured_at);
}

void PlaybackSession::add_to_live_video_source(u64 source_id, Media::CodecID codec_id, bool is_keyframe, MonotonicTime captured_at, ReadonlyBytes data)
{
    auto live_source = m_live_sources.get(source_id);
    if (!live_source.has_value() || live_source.value()->track().type() != Media::TrackType::Video)
        return;
    auto frame_data = FixedArray<u8>::create(data);
    if (frame_data.is_error())
        return;
    live_source.value()->push_video_frame(codec_id, is_keyframe ? Media::FrameFlags::Keyframe : Media::FrameFlags::None, captured_at, frame_data.release_value());
}

void PlaybackSession::end_live_source(u64 source_id)
{
    if (auto live_source = m_live_sources.get(source_id); live_source.has_value())
        live_source.value()->end();
}

void PlaybackSession::set_live_source_enabled(u64 source_id, bool enabled, Optional<Gfx::IntSize> picture_size)
{
    if (auto live_source = m_live_sources.get(source_id); live_source.has_value())
        live_source.value()->set_enabled(enabled, picture_size);
}

void PlaybackSession::remove_live_source(u64 seek_request_id, u64 source_id)
{
    m_applied_seek_request_id = seek_request_id;
    if (auto live_source = m_live_sources.take(source_id); live_source.has_value()) {
        stop_live_source(live_source.value());
        m_manager->remove_media_source(live_source.value());
    }
    report_playback_state();
}

void PlaybackSession::report_playback_state()
{
    dbgln_if(PLAYBACK_MANAGER_DEBUG, "PlaybackSession({}): Reporting {} playing={} available={} settled={} time={} after seek {}", m_id, m_manager->state(), m_manager->is_playing(), to_underlying(m_manager->available_data()), m_manager->playback_state_is_settled(), m_manager->current_time(), m_applied_seek_request_id);
    m_reported_playback_state_is_settled = m_manager->playback_state_is_settled();
    m_connection.async_playback_session_state_changed(m_id, m_applied_seek_request_id, m_manager->state(), m_manager->is_playing(), m_manager->available_data(), m_reported_playback_state_is_settled, m_manager->current_time());
}

void PlaybackSession::set_reports_debug_info(bool reports)
{
    if (!reports) {
        m_manager->set_debug_info_reporter(nullptr);
        return;
    }
    m_manager->set_debug_info_reporter([this](Media::PlaybackDebugInfo info) {
        m_connection.async_playback_session_debug_info_reported(m_id, info);
    });
}

void PlaybackSession::report_media_stream_scan_states()
{
    for (auto& [stream_id, source] : m_media_stream_sources) {
        auto const& scan_state = source.demuxer->scan_state();
        if (scan_state == source.reported_scan_state)
            continue;
        source.reported_scan_state = scan_state;
        m_connection.async_playback_session_media_stream_scan_state_changed(m_id, stream_id, scan_state);
    }
}

void PlaybackSession::add_media_stream_source(u64 stream_id, NonnullRefPtr<Media::MediaStream> const& stream)
{
    m_manager->add_media_source(stream)
        ->when_resolved([this, stream_id](Media::PlaybackManager::AddedTracks& added_tracks) {
            auto scan_state = added_tracks.demuxer->scan_state();
            m_media_stream_sources.set(stream_id, { added_tracks.demuxer, scan_state });
            m_connection.async_playback_session_media_source_added(m_id, stream_id, move(added_tracks.audio_tracks), move(added_tracks.video_tracks), m_manager->preferred_audio_track(), m_manager->preferred_video_track(), m_manager->start_time_realtime(), m_manager->earliest_possible_position(), move(scan_state));
        })
        .when_rejected([this, stream_id](Media::DecoderError& error) {
            m_connection.async_playback_session_media_stream_source_failed(m_id, stream_id, move(error));
        });
}

void PlaybackSession::start(u64 seek_request_id)
{
    m_applied_seek_request_id = seek_request_id;
    m_manager->start();
    report_playback_state();
}

void PlaybackSession::seek(u64 seek_request_id, AK::Duration timestamp, Media::SeekMode mode)
{
    dbgln_if(PLAYBACK_MANAGER_DEBUG, "PlaybackSession({}): Applying seek {} to {} ({})", m_id, seek_request_id, timestamp, mode);
    m_applied_seek_request_id = seek_request_id;
    m_manager->seek(timestamp, mode);
    // Seeking again while seeking changes no state, so the renderer learns the chosen timestamp from here.
    report_playback_state();
}

void PlaybackSession::set_audio_track_enabled(u64 seek_request_id, Media::Track const& track, bool enabled, bool resume_ended_playback)
{
    m_applied_seek_request_id = seek_request_id;
    if (m_manager->audio_tracks().contains_slow(track) && m_manager->track_is_enabled(track) != enabled) {
        if (enabled)
            m_manager->enable_an_audio_track(track, resume_ended_playback ? Media::PlaybackManager::ResumeEndedPlayback::Yes : Media::PlaybackManager::ResumeEndedPlayback::No);
        else
            m_manager->disable_an_audio_track(track);
    }
    // Reports emitted before the change carry the previous id, so the renderer relearns the state from here.
    report_playback_state();
}

void PlaybackSession::reserve_video_sink(u64 seek_request_id, Media::Track const& track, Media::VideoSinkHandle handle, bool resume_ended_playback)
{
    m_applied_seek_request_id = seek_request_id;
    if (m_manager->video_tracks().contains_slow(track)) {
        m_manager->reserve_video_sink_handle(track, handle, resume_ended_playback ? Media::PlaybackManager::ResumeEndedPlayback::Yes : Media::PlaybackManager::ResumeEndedPlayback::No);
        m_manager->set_video_resize_handler(handle, [this, handle](Gfx::Size<u32> size) {
            m_connection.async_playback_session_video_resized(m_id, handle, size.width(), size.height());
        });
    }
    report_playback_state();
}

void PlaybackSession::disable_video_sink(u64 seek_request_id, Media::VideoSinkHandle handle)
{
    m_applied_seek_request_id = seek_request_id;
    m_manager->disable_video_sink_by_handle(handle);
    report_playback_state();
}

void PlaybackSession::add_source_buffer_demuxer(u64 source_buffer_id, u64 instance_id, NonnullRefPtr<Media::Demuxer> const& demuxer)
{
    m_manager->add_media_source(demuxer)
        ->when_resolved([this, source_buffer_id, instance_id](Media::PlaybackManager::AddedTracks& added_tracks) {
            // A source buffer's ranges reach the renderer with each append or removal that it completes.
            m_connection.async_playback_session_source_buffer_media_source_added(m_id, source_buffer_id, move(added_tracks.audio_tracks), move(added_tracks.video_tracks), m_manager->preferred_audio_track(), m_manager->preferred_video_track(), m_manager->start_time_realtime(), m_manager->earliest_possible_position());
            finish_source_buffer_track_addition(source_buffer_id, instance_id, TrackAdditionOutcome::Added);
        })
        .when_rejected([this, source_buffer_id, instance_id](Media::DecoderError& error) {
            dbgln("PlaybackSession({}): Could not add the tracks of source buffer {}: {}", m_id, source_buffer_id, error.description());
            finish_source_buffer_track_addition(source_buffer_id, instance_id, TrackAdditionOutcome::Failed);
        });
}

void PlaybackSession::finish_source_buffer_track_addition(u64 source_buffer_id, u64 instance_id, TrackAdditionOutcome outcome)
{
    // The renderer may have destroyed the source buffer while its tracks were being added, and may have created
    // another with the same ID since, which has nothing to do with these tracks.
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer || source_buffer->instance_id != instance_id)
        return;
    VERIFY(source_buffer->is_adding_tracks);
    source_buffer->is_adding_tracks = false;

    auto held_messages = move(source_buffer->held_messages);
    if (outcome == TrackAdditionOutcome::Failed) {
        source_buffer->demuxer_in_playback = nullptr;
        // The segment's tracks cannot be played, so the append that delivered it fails, and nothing it produced is
        // reported. The renderer's append error algorithm resets the parser.
        auto failed_append_generation = source_buffer->first_initialization_segment_append_generation;
        held_messages.remove_all_matching([&](auto const& message) { return message.append_generation == failed_append_generation; });
        m_connection.async_source_buffer_append_failed(m_id, source_buffer_id, failed_append_generation, published_state_for_renderer(*source_buffer));
    }
    for (auto& message : held_messages)
        message.send();
}

void PlaybackSession::send_or_hold(SourceBuffer& source_buffer, Optional<u64> append_generation, Function<void()> send)
{
    if (!source_buffer.is_adding_tracks) {
        send();
        return;
    }
    source_buffer.held_messages.append({ append_generation, move(send) });
}

PlaybackSession::SourceBuffer* PlaybackSession::find_source_buffer(u64 source_buffer_id)
{
    auto it = m_source_buffers.find(source_buffer_id);
    if (it == m_source_buffers.end())
        return nullptr;
    return &it->value;
}

void PlaybackSession::create_source_buffer(u64 source_buffer_id)
{
    if (m_source_buffers.contains(source_buffer_id)) {
        m_connection.did_misbehave("Duplicate source buffer ID");
        return;
    }

    auto processor = adopt_ref(*new Media::MediaSourceExtensions::SourceBufferProcessor());
    processor->set_duration_change_callback([this, source_buffer_id](double duration) {
        m_connection.async_source_buffer_duration_received(m_id, source_buffer_id, duration);
    });
    processor->set_first_initialization_segment_callback([this, source_buffer_id](Media::MediaSourceExtensions::InitializationSegmentData&& segment) {
        auto* source_buffer = find_source_buffer(source_buffer_id);
        if (!source_buffer)
            return;
        source_buffer->first_initialization_segment_append_generation = source_buffer->append_generation;

        if (!segment.audio_tracks.is_empty() || !segment.video_tracks.is_empty()) {
            source_buffer->is_adding_tracks = true;
            source_buffer->demuxer_in_playback = segment.demuxer;
            add_source_buffer_demuxer(source_buffer_id, source_buffer->instance_id, segment.demuxer);
        }
        send_or_hold(*source_buffer, source_buffer->append_generation, [this, source_buffer_id, audio_tracks = move(segment.audio_tracks), video_tracks = move(segment.video_tracks), text_tracks = move(segment.text_tracks)] mutable {
            m_connection.async_source_buffer_first_initialization_segment_received(m_id, source_buffer_id, move(audio_tracks), move(video_tracks), move(text_tracks));
        });
    });
    processor->set_append_error_callback([this, source_buffer_id] {
        if (auto* source_buffer = find_source_buffer(source_buffer_id))
            source_buffer->append_outcome = AppendOutcome::Failed;
    });
    processor->set_coded_frame_processing_done_callback([this, source_buffer_id](AK::Duration group_end_timestamp) {
        auto* source_buffer = find_source_buffer(source_buffer_id);
        if (!source_buffer)
            return;
        send_or_hold(*source_buffer, source_buffer->append_generation, [this, source_buffer_id, group_end_timestamp] {
            m_connection.async_source_buffer_coded_frames_processed(m_id, source_buffer_id, group_end_timestamp);
        });
    });
    processor->set_append_done_callback([this, source_buffer_id] {
        if (auto* source_buffer = find_source_buffer(source_buffer_id))
            source_buffer->append_outcome = AppendOutcome::Completed;
    });

    m_source_buffers.set(source_buffer_id, SourceBuffer { .processor = move(processor), .instance_id = m_next_source_buffer_instance_id++, .pending_append_data = {}, .append_outcome = AppendOutcome::Pending });
}

void PlaybackSession::destroy_source_buffer(u64 source_buffer_id)
{
    m_source_buffers.remove(source_buffer_id);
}

void PlaybackSession::remove_source_buffer_media_source(u64 seek_request_id, u64 source_buffer_id)
{
    m_applied_seek_request_id = seek_request_id;
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (source_buffer && source_buffer->demuxer_in_playback) {
        m_manager->remove_media_source(*source_buffer->demuxer_in_playback);
        source_buffer->demuxer_in_playback = nullptr;
        // The manager abandons an addition that is still in progress, so the messages it held are released here.
        if (source_buffer->is_adding_tracks)
            finish_source_buffer_track_addition(source_buffer_id, source_buffer->instance_id, TrackAdditionOutcome::Abandoned);
    }
    report_playback_state();
}

void PlaybackSession::set_source_buffer_content_type(u64 source_buffer_id, StringView subtype)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;

    OwnPtr<Media::MediaSourceExtensions::ByteStreamParser> parser;
    if (subtype == "webm"sv)
        parser = make<Media::MediaSourceExtensions::WebMByteStreamParser>();
    else if (subtype == "mp4"sv)
        parser = make<Media::MediaSourceExtensions::ISOBMFFByteStreamParser>();
    if (!parser) {
        m_connection.did_misbehave("Unsupported source buffer content type");
        return;
    }
    source_buffer->processor->run(Commands::SetParser { parser.release_nonnull() });
    source_buffer->has_parser = true;
}

void PlaybackSession::add_to_source_buffer_input(u64 source_buffer_id, ReadonlyBytes data)
{
    if (auto* source_buffer = find_source_buffer(source_buffer_id))
        source_buffer->pending_append_data.append(data);
}

void PlaybackSession::run_source_buffer_append(u64 source_buffer_id, u64 append_generation)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;
    if (!source_buffer->has_parser) {
        m_connection.did_misbehave("Appending to a source buffer that has no content type");
        return;
    }
    auto data = move(source_buffer->pending_append_data);

    source_buffer->append_outcome = AppendOutcome::Pending;
    source_buffer->append_generation = append_generation;
    source_buffer->processor->run(Commands::BufferAppend { move(data) });
    // The renderer may stop holding the media element once the append is done, so it must first learn whether the
    // data that the append delivered can still change the playback state.
    m_manager->update_whether_playback_state_is_settled();

    // The callbacks run within the append and may have destroyed this source buffer's entry.
    source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;
    auto state = published_state_for_renderer(*source_buffer);
    switch (source_buffer->append_outcome) {
    case AppendOutcome::Completed:
        send_or_hold(*source_buffer, append_generation, [this, source_buffer_id, append_generation, state = move(state)] mutable {
            m_connection.async_source_buffer_append_completed(m_id, source_buffer_id, append_generation, move(state));
        });
        break;
    case AppendOutcome::Failed:
        send_or_hold(*source_buffer, append_generation, [this, source_buffer_id, append_generation, state = move(state)] mutable {
            m_connection.async_source_buffer_append_failed(m_id, source_buffer_id, append_generation, move(state));
        });
        break;
    case AppendOutcome::Pending:
        VERIFY_NOT_REACHED();
    }
}

void PlaybackSession::remove_source_buffer_coded_frames(u64 source_buffer_id, AK::Duration start, AK::Duration end)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;
    source_buffer->processor->run(Commands::CodedFrameRemoval { start, end });
    send_or_hold(*source_buffer, {}, [this, source_buffer_id, state = published_state_for_renderer(*source_buffer)] mutable {
        m_connection.async_source_buffer_removal_completed(m_id, source_buffer_id, move(state));
    });
}

void PlaybackSession::run_source_buffer_coded_frame_eviction(u64 source_buffer_id, size_t new_data_size)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;
    // Eviction runs against our own playback position, so that the renderer never needs to ask for it.
    source_buffer->processor->run(Commands::CodedFrameEviction { new_data_size, m_manager->current_time() });
}

Optional<Media::MediaSourceExtensions::PublishedState> PlaybackSession::source_buffer_published_state(u64 source_buffer_id)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return {};
    return published_state_for_renderer(*source_buffer);
}

// The renderer predicts from the evictable bytes whether an append fits without waiting for eviction, so they are
// counted against our playback position whenever the state is sent.
Media::MediaSourceExtensions::PublishedState PlaybackSession::published_state_for_renderer(SourceBuffer const& source_buffer) const
{
    auto state = source_buffer.processor->published_state();
    auto current_time = m_manager->current_time();
    state.evictable_bytes = source_buffer.processor->evictable_bytes(current_time);
    state.evictable_bytes_position = current_time;
    return state;
}

void PlaybackSession::run_source_buffer_command(u64 source_buffer_id, Media::MediaSourceExtensions::Command command)
{
    auto* source_buffer = find_source_buffer(source_buffer_id);
    if (!source_buffer)
        return;
    source_buffer->processor->run(move(command));
}

}
