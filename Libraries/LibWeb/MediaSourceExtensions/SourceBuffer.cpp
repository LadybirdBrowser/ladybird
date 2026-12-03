/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibMedia/MediaSourceExtensions/SourceBufferProcessor.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaClient/RemoteSourceBuffer.h>
#include <LibWeb/HTML/AudioTrack.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/VideoTrack.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

// NB: SourceBuffer is implemented in Bindings/Rust/src/media_source_extensions/source_buffer.rs. This is the part of
//     it that talks to the media server: the RemoteSourceBuffer that runs the coded frame processing, which the Rust
//     object owns through a SourceBufferEngine.

namespace Web::MediaSourceExtensions {

struct SourceBufferEngine {
    AK_ALLOC_WITH_KMALLOC;

    // Null once the SourceBuffer is removed from its parent media source.
    RefPtr<MediaClient::RemoteSourceBuffer> remote_source_buffer;
    Media::MediaSourceExtensions::PublishedState published_state_after_destruction;

    Media::MediaSourceExtensions::PublishedState const& published_state() const
    {
        if (!remote_source_buffer)
            return published_state_after_destruction;
        return remote_source_buffer->published_state();
    }
};

// The parts of the published state that the SourceBuffer reads, as source_buffer.rs declares them.
struct SourceBufferPublishedState {
    Media::MediaSourceExtensions::AppendMode mode;
    bool generate_timestamps_flag;
    bool parsing_media_segment;
    bool buffer_full;
    double highest_presentation_timestamp;
    double highest_end_time;
};

// The tracks of a first initialization segment, which source_buffer.rs reads while the call lends them.
struct InitializationSegmentTracks {
    Vector<Media::Track> const& audio_tracks;
    Vector<Media::Track> const& video_tracks;
    Vector<Media::Track> const& text_tracks;

    Media::Track const& track(u8 kind, size_t index) const
    {
        switch (kind) {
        case 0:
            return audio_tracks[index];
        case 1:
            return video_tracks[index];
        default:
            return text_tracks[index];
        }
    }
};

extern "C" {
// Defined in Bindings/Rust/src/media_source_extensions/source_buffer.rs.
void web_rust_source_buffer_duration_received(JSVM*, void* source_buffer, double duration);
void web_rust_source_buffer_first_initialization_segment_received(JSVM*, void* source_buffer, InitializationSegmentTracks const*);
void web_rust_source_buffer_append_failed(JSVM*, void* source_buffer, u64 append_generation);
void web_rust_source_buffer_coded_frames_processed(JSVM*, void* source_buffer, double group_end_timestamp);
void web_rust_source_buffer_append_completed(JSVM*, void* source_buffer, u64 append_generation);
void web_rust_source_buffer_removal_completed(JSVM*, void* source_buffer);

// Declared in Bindings/Rust/src/media_source_extensions/source_buffer.rs.
SourceBufferEngine* web_source_buffer_engine_create(HTML::HTMLMediaElement&, void* source_buffer);
void web_source_buffer_engine_destroy(SourceBufferEngine*);
void web_source_buffer_engine_clear_callbacks(SourceBufferEngine&);
void web_source_buffer_engine_destroy_resources(SourceBufferEngine&);
SourceBufferPublishedState web_source_buffer_engine_published_state(SourceBufferEngine const&);
double web_source_buffer_engine_timestamp_offset(SourceBufferEngine const&, double timestamp_offset_assigned_by_script);
void web_source_buffer_engine_set_timestamp_offset(SourceBufferEngine&, double);
void web_source_buffer_engine_set_append_window(SourceBufferEngine&, double start, double end);
void web_source_buffer_engine_set_mode(SourceBufferEngine&, Media::MediaSourceExtensions::AppendMode);
void web_source_buffer_engine_set_content_type(SourceBufferEngine&, FlatPtr type);
void web_source_buffer_engine_set_generate_timestamps_flag(SourceBufferEngine&, bool);
void web_source_buffer_engine_set_pending_initialization_segment_for_change_type_flag(SourceBufferEngine&, bool);
void web_source_buffer_engine_set_reached_end_of_stream(SourceBufferEngine&, bool);
void* web_source_buffer_engine_buffered(SourceBufferEngine const&);
void web_source_buffer_engine_run_coded_frame_eviction(SourceBufferEngine&, size_t new_data_size);
void web_source_buffer_engine_enqueue_append(SourceBufferEngine&, ReadonlyBytes);
void web_source_buffer_engine_abandon_append(SourceBufferEngine&);
void web_source_buffer_engine_send_pending_append(SourceBufferEngine&, u64 append_generation);
void web_source_buffer_engine_reset_parser_state(SourceBufferEngine&);
void web_source_buffer_engine_remove_coded_frames(SourceBufferEngine&, double start, double end);
size_t web_initialization_segment_track_count(InitializationSegmentTracks const&, u8 kind);
void* web_initialization_segment_create_media_track(InitializationSegmentTracks const&, u8 kind, size_t index, HTML::HTMLMediaElement&);
u8 web_initialization_segment_track_kind(InitializationSegmentTracks const&, u8 kind, size_t index);
FlatPtr web_initialization_segment_track_label(InitializationSegmentTracks const&, size_t index);
FlatPtr web_initialization_segment_track_language(InitializationSegmentTracks const&, size_t index);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

static void clear_callbacks(MediaClient::RemoteSourceBuffer& remote_source_buffer)
{
    remote_source_buffer.on_duration_received = nullptr;
    remote_source_buffer.on_first_initialization_segment_received = nullptr;
    remote_source_buffer.on_append_failed = nullptr;
    remote_source_buffer.on_coded_frames_processed = nullptr;
    remote_source_buffer.on_append_completed = nullptr;
    remote_source_buffer.on_removal_completed = nullptr;
}

// NB: The callbacks name the SourceBuffer by its cell, which stays live for as long as they are set: the SourceBuffer
//     clears them when it destroys its resources, or when it is finalized.
SourceBufferEngine* web_source_buffer_engine_create(HTML::HTMLMediaElement& media_element, void* source_buffer)
{
    auto remote_source_buffer = MediaClient::RemoteSourceBuffer::create(media_element.playback_manager());

    remote_source_buffer->on_duration_received = [source_buffer](double new_duration) {
        web_rust_source_buffer_duration_received(vm_abi(), source_buffer, new_duration);
    };
    remote_source_buffer->on_first_initialization_segment_received = [source_buffer](Vector<Media::Track> audio_tracks, Vector<Media::Track> video_tracks, Vector<Media::Track> text_tracks) {
        InitializationSegmentTracks tracks { audio_tracks, video_tracks, text_tracks };
        web_rust_source_buffer_first_initialization_segment_received(vm_abi(), source_buffer, &tracks);
    };
    remote_source_buffer->on_append_failed = [source_buffer](u64 append_generation) {
        web_rust_source_buffer_append_failed(vm_abi(), source_buffer, append_generation);
    };
    remote_source_buffer->on_coded_frames_processed = [source_buffer](AK::Duration group_end_timestamp) {
        web_rust_source_buffer_coded_frames_processed(vm_abi(), source_buffer, group_end_timestamp.to_seconds_f64());
    };
    remote_source_buffer->on_append_completed = [source_buffer](u64 append_generation) {
        web_rust_source_buffer_append_completed(vm_abi(), source_buffer, append_generation);
    };
    remote_source_buffer->on_removal_completed = [source_buffer] {
        web_rust_source_buffer_removal_completed(vm_abi(), source_buffer);
    };

    return new SourceBufferEngine { move(remote_source_buffer), {} };
}

void web_source_buffer_engine_destroy(SourceBufferEngine* engine)
{
    if (engine->remote_source_buffer)
        clear_callbacks(*engine->remote_source_buffer);
    delete engine;
}

void web_source_buffer_engine_clear_callbacks(SourceBufferEngine& engine)
{
    if (engine.remote_source_buffer)
        clear_callbacks(*engine.remote_source_buffer);
}

void web_source_buffer_engine_destroy_resources(SourceBufferEngine& engine)
{
    auto& remote_source_buffer = *engine.remote_source_buffer;
    if (auto* playback_manager = remote_source_buffer.playback_manager())
        playback_manager->remove_media_source(remote_source_buffer);
    clear_callbacks(remote_source_buffer);
    engine.published_state_after_destruction = remote_source_buffer.published_state();
    engine.remote_source_buffer = nullptr;
}

SourceBufferPublishedState web_source_buffer_engine_published_state(SourceBufferEngine const& engine)
{
    auto const& state = engine.published_state();
    return {
        .mode = state.mode,
        .generate_timestamps_flag = state.generate_timestamps_flag,
        .parsing_media_segment = state.append_state == Media::MediaSourceExtensions::AppendState::ParsingMediaSegment,
        .buffer_full = state.buffer_full,
        .highest_presentation_timestamp = state.highest_presentation_timestamp.to_seconds_f64(),
        .highest_end_time = state.highest_end_time.to_seconds_f64(),
    };
}

double web_source_buffer_engine_timestamp_offset(SourceBufferEngine const& engine, double timestamp_offset_assigned_by_script)
{
    // NB: The media server keeps the offset in nanoseconds, so reading it back would round the value that was
    //     assigned. Scripts compare the two to decide whether to assign it again, so hand back the assigned value
    //     until coded frame processing moves the offset elsewhere.
    auto published_timestamp_offset = engine.published_state().timestamp_offset;
    if (published_timestamp_offset == AK::Duration::from_seconds_f64(timestamp_offset_assigned_by_script))
        return timestamp_offset_assigned_by_script;
    return published_timestamp_offset.to_seconds_f64();
}

void web_source_buffer_engine_set_timestamp_offset(SourceBufferEngine& engine, double timestamp_offset)
{
    engine.remote_source_buffer->set_timestamp_offset(AK::Duration::from_seconds_f64(timestamp_offset));
}

void web_source_buffer_engine_set_append_window(SourceBufferEngine& engine, double start, double end)
{
    auto end_duration = AK::Duration::max();
    if (!isinf(end))
        end_duration = AK::Duration::from_seconds_f64(end);
    engine.remote_source_buffer->set_append_window(AK::Duration::from_seconds_f64(start), end_duration);
}

void web_source_buffer_engine_set_mode(SourceBufferEngine& engine, Media::MediaSourceExtensions::AppendMode mode)
{
    engine.remote_source_buffer->set_mode(mode);
}

void web_source_buffer_engine_set_content_type(SourceBufferEngine& engine, FlatPtr raw_type)
{
    auto type = Utf16String::from_raw(raw_type);
    auto mime_type = MimeSniff::MimeType::parse(type.utf16_view());
    VERIFY(mime_type.has_value());
    engine.remote_source_buffer->set_content_type_subtype(mime_type->subtype());
}

void web_source_buffer_engine_set_generate_timestamps_flag(SourceBufferEngine& engine, bool flag)
{
    engine.remote_source_buffer->set_generate_timestamps_flag(flag);
}

void web_source_buffer_engine_set_pending_initialization_segment_for_change_type_flag(SourceBufferEngine& engine, bool flag)
{
    engine.remote_source_buffer->set_pending_initialization_segment_for_change_type_flag(flag);
}

void web_source_buffer_engine_set_reached_end_of_stream(SourceBufferEngine& engine, bool reached_end_of_stream)
{
    engine.remote_source_buffer->set_reached_end_of_stream(reached_end_of_stream);
}

void* web_source_buffer_engine_buffered(SourceBufferEngine const& engine)
{
    // NB: The steps that compute the buffered ranges are implemented by DemuxerScanState::buffered_ranges(), which the
    //     media server also uses to limit playback. The track buffer ranges are published after each command, so this
    //     read never observes a partial append, and the end of the stream is tracked here, so readyState changes take
    //     effect at once.
    auto ranges = engine.remote_source_buffer->scan_state().buffered_ranges();
    Vector<HTML::TimeRanges::Range> time_ranges;
    time_ranges.ensure_capacity(ranges.size());
    for (auto const& range : ranges)
        time_ranges.unchecked_append({ range.start.to_seconds_f64(), range.end.to_seconds_f64() });
    return HTML::TimeRanges::create(time_ranges).ptr();
}

// https://w3c.github.io/media-source/#sourcebuffer-prepare-append
void web_source_buffer_engine_run_coded_frame_eviction(SourceBufferEngine& engine, size_t new_data_size)
{
    // AD-HOC: Decide whether to run the eviction synchronously. The estimate here errs on the side of synchronous
    //         eviction, so that the [[buffer full flag]], which we opt to set proactively during an eviction that
    //         cannot free enough space, will be updated before we decide whether to throw the QuotaExceededError.
    //         An eviction that is estimated to make room will clear the flag, so it can run asynchronously even
    //         while the flag is set.
    auto& remote_source_buffer = *engine.remote_source_buffer;
    auto const& state = engine.published_state();
    auto must_wait_for_eviction = [&] {
        // NB: Before the first initialization segment, there are no track buffers to fill or evict from.
        if (state.capacity_bytes == 0)
            return false;
        return state.buffered_bytes - remote_source_buffer.evictable_bytes_lower_bound() + new_data_size > state.capacity_bytes;
    }();
    if (must_wait_for_eviction) {
        dbgln("SourceBuffer: Waiting for coded frame eviction (buffer full: {}, buffered: {}, evictable: {}, new: {}, capacity: {})",
            state.buffer_full, state.buffered_bytes, remote_source_buffer.evictable_bytes_lower_bound(), new_data_size, state.capacity_bytes);
        remote_source_buffer.run_coded_frame_eviction_synchronously(new_data_size);
    } else {
        remote_source_buffer.run_coded_frame_eviction_known_to_make_room(new_data_size);
    }
}

void web_source_buffer_engine_enqueue_append(SourceBufferEngine& engine, ReadonlyBytes bytes)
{
    engine.remote_source_buffer->enqueue_append(MUST(ByteBuffer::copy(bytes)));
}

void web_source_buffer_engine_abandon_append(SourceBufferEngine& engine)
{
    engine.remote_source_buffer->abandon_append();
}

void web_source_buffer_engine_send_pending_append(SourceBufferEngine& engine, u64 append_generation)
{
    engine.remote_source_buffer->send_pending_append(append_generation);
}

void web_source_buffer_engine_reset_parser_state(SourceBufferEngine& engine)
{
    engine.remote_source_buffer->reset_parser_state();
}

void web_source_buffer_engine_remove_coded_frames(SourceBufferEngine& engine, double start, double end)
{
    engine.remote_source_buffer->remove_coded_frames(AK::Duration::from_seconds_f64(start), AK::Duration::from_seconds_f64(end));
}

size_t web_initialization_segment_track_count(InitializationSegmentTracks const& tracks, u8 kind)
{
    switch (kind) {
    case 0:
        return tracks.audio_tracks.size();
    case 1:
        return tracks.video_tracks.size();
    default:
        return tracks.text_tracks.size();
    }
}

void* web_initialization_segment_create_media_track(InitializationSegmentTracks const& tracks, u8 kind, size_t index, HTML::HTMLMediaElement& media_element)
{
    // NB: The MediaTrackBase constructor assigns the language and the label.
    if (kind == 0)
        return HTML::AudioTrack::create(media_element, tracks.track(kind, index)).ptr();
    return HTML::VideoTrack::create(media_element, tracks.track(kind, index)).ptr();
}

u8 web_initialization_segment_track_kind(InitializationSegmentTracks const& tracks, u8 kind, size_t index)
{
    return to_underlying(tracks.track(kind, index).kind());
}

FlatPtr web_initialization_segment_track_label(InitializationSegmentTracks const& tracks, size_t index)
{
    return Utf16String { tracks.text_tracks[index].label() }.into_raw();
}

FlatPtr web_initialization_segment_track_language(InitializationSegmentTracks const& tracks, size_t index)
{
    return Utf16String { tracks.text_tracks[index].language() }.into_raw();
}

}
