/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibCompositing/Video/VideoFrameHold.h>
#include <LibCompositing/Video/VideoSinkHandle.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWebCommon/HTML/CORSSettingAttribute.h>

namespace Web::HTML {

class MediaControls;

void queue_a_media_element_task(HTMLMediaElement&, GC::Ref<GC::Function<void(HTMLMediaElement&)>>, Task::Retention = Task::Retention::DroppedWithDocument);
Task::Source media_element_event_task_source(HTMLMediaElement const&);

bool is_media_fetching(HTMLMediaElement const&);

GC::Ptr<MediaError> media_error(HTMLMediaElement const&);

Utf16String const& media_current_src(HTMLMediaElement const&);
Optional<URL::URL> media_fetched_url(HTMLMediaElement const&);

bool has_media_stream_provider(HTMLMediaElement const&);

GC::Ref<TimeRanges> media_buffered(HTMLMediaElement const&);
GC::Ref<TimeRanges> media_seekable(HTMLMediaElement const&);

enum class MediaReadyState : u8 {
    HaveNothing = DOM::RustFFI::HAVE_NOTHING,
    HaveMetadata = DOM::RustFFI::HAVE_METADATA,
    HaveCurrentData = DOM::RustFFI::HAVE_CURRENT_DATA,
    HaveFutureData = DOM::RustFFI::HAVE_FUTURE_DATA,
    HaveEnoughData = DOM::RustFFI::HAVE_ENOUGH_DATA,
};
MediaReadyState media_ready_state(HTMLMediaElement const&);
bool is_media_blocked(HTMLMediaElement const&);
bool is_media_stalled(HTMLMediaElement const&);

bool is_media_seeking(HTMLMediaElement const&);

double media_current_time(HTMLMediaElement const&);
void set_media_current_time(HTMLMediaElement&, double);
void fast_seek_media(HTMLMediaElement&, double);
void seek_from_media_controls(HTMLMediaElement&, double);

double media_current_playback_position(HTMLMediaElement const&);

// FIXME: Handle unbounded media resources.
double media_duration(HTMLMediaElement const&);
bool media_shows_poster(HTMLMediaElement const&);
bool is_media_paused(HTMLMediaElement const&);
bool has_media_ended(HTMLMediaElement const&);
bool is_media_potentially_playing(HTMLMediaElement const&);
void play_media(HTMLMediaElement&, GC::Ref<WebIDL::Promise>);
void play_media_from_user_interaction(HTMLMediaElement&);
void pause_media(HTMLMediaElement&);

double media_volume(HTMLMediaElement const&);
void set_media_volume(HTMLMediaElement&, double);

double media_playback_rate(HTMLMediaElement const&);
bool can_change_media_playback_rate(HTMLMediaElement const&);
void set_media_playback_rate_from_user(HTMLMediaElement&, double);

bool is_media_muted(HTMLMediaElement const&);
void set_media_muted(HTMLMediaElement&, bool);

// When a media element is created by an HTML or XML parser, and when it is popped off the stack of open elements of
// one: https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
void set_media_blocked_on_parser(HTMLMediaElement&);
void media_element_did_pop_off_parser_stack_of_open_elements(HTMLMediaElement&);

void toggle_media_fullscreen(HTMLMediaElement&);

bool is_media_playing_audio(HTMLMediaElement const&);

GC::Ref<AudioTrackList> media_audio_tracks(HTMLMediaElement const&);
GC::Ref<VideoTrackList> media_video_tracks(HTMLMediaElement const&);
GC::Ref<TextTrackList> media_text_tracks(HTMLMediaElement const&);

void add_current_video_sink(HTMLMediaElement&);
enum class DocumentWasLaidOut {
    No,
    Yes,
};
void sync_video_sink_ticking(HTMLMediaElement const&, DocumentWasLaidOut = DocumentWasLaidOut::Yes);
void video_sink_ticking_inputs_changed(HTMLMediaElement&);
void detach_video_sink_edge(HTMLMediaElement&);
bool video_sink_is_ticking_for_testing(HTMLMediaElement const&);

bool should_expose_media_user_interface(HTMLMediaElement const&);
void update_media_controls(HTMLMediaElement&);
void update_screen_wake_lock(HTMLMediaElement&);
void media_element_for_controls_changed(HTMLMediaElement&);
void set_picture_in_picture_window_controls_in_use(HTMLMediaElement&, bool);

// The statistics overlay describes how the media is decoded and played, for people diagnosing playback.
bool is_media_showing_statistics(HTMLMediaElement const&);
void set_media_showing_statistics(HTMLMediaElement&, bool);
// The playback describes itself at an interval to the controls that listen, for their statistics. These may be a
// Picture-in-Picture player's controls rather than the element's own.
void add_playback_debug_info_listener(HTMLMediaElement&, MediaControls&);
void remove_playback_debug_info_listener(HTMLMediaElement&, MediaControls&);
void clear_playback_debug_info(HTMLMediaElement&);

Optional<Compositing::VideoSinkHandle> video_sink_handle(HTMLMediaElement const&);
Optional<Compositing::CapturedVideoFrame> capture_current_video_frame(HTMLMediaElement const&);
CORSSettingAttribute media_cors_setting(HTMLMediaElement const&);
bool media_data_is_cors_cross_origin(HTMLMediaElement const&);

struct VideoFrameCounts {
    u64 presented { 0 };
    u64 dropped { 0 };

    VideoFrameCounts operator+(VideoFrameCounts const& other) const { return { presented + other.presented, dropped + other.dropped }; }
    VideoFrameCounts operator-(VideoFrameCounts const& other) const { return { presented - other.presented, dropped - other.dropped }; }
    VideoFrameCounts& operator+=(VideoFrameCounts const& other) { return *this = *this + other; }
};
VideoFrameCounts video_frame_counts(HTMLMediaElement const&);
VideoFrameCounts video_frame_counts_since_last_load(HTMLMediaElement const&);

struct PresentedVideoFrame {
    u64 presented_frames { 0 };
    AK::Duration media_time;
    MonotonicTime presentation_time;
    u32 width { 0 };
    u32 height { 0 };
};
Optional<PresentedVideoFrame> hold_presented_video_frame_for_callbacks(HTMLMediaElement&);
void release_presented_video_frame_held_for_callbacks(HTMLMediaElement&);

// NB: A move runs no children changed steps, so the move algorithm reports these instead.
void media_element_child_moved_out(HTMLMediaElement&, DOM::Node const& child, GC::Ptr<DOM::Node> old_previous_sibling);
void media_element_child_moved_in(HTMLMediaElement&);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
bool run_media_step(DOM::Node*, DOM::RustFFI::MediaStep, double argument);
void queue_media_task(DOM::Node*, DOM::RustFFI::MediaTask, u64 argument);
void set_media_error(DOM::Node*, u8 code, size_t message);

}
