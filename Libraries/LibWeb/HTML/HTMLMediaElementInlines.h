/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLMediaElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Utf16String.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWebCommon/HTML/CORSSettingAttribute.h>

namespace Web::HTML {

void queue_a_media_element_task(HTMLMediaElement&, GC::Ref<GC::Function<void(HTMLMediaElement&)>>, Task::Retention = Task::Retention::DroppedWithDocument);
Task::Source media_element_event_task_source(HTMLMediaElement const&);

bool is_media_fetching(HTMLMediaElement const&);

Utf16String const& media_current_src(HTMLMediaElement const&);
Optional<URL::URL> media_fetched_url(HTMLMediaElement const&);

bool has_media_stream_provider(HTMLMediaElement const&);

enum class MediaReadyState : u8 {
    HaveNothing = DOM::RustFFI::HAVE_NOTHING,
    HaveMetadata = DOM::RustFFI::HAVE_METADATA,
    HaveCurrentData = DOM::RustFFI::HAVE_CURRENT_DATA,
    HaveFutureData = DOM::RustFFI::HAVE_FUTURE_DATA,
    HaveEnoughData = DOM::RustFFI::HAVE_ENOUGH_DATA,
};
MediaReadyState media_ready_state(HTMLMediaElement const&);
bool is_media_blocked(HTMLMediaElement const&);

double media_current_time(HTMLMediaElement const&);
void set_media_current_time(HTMLMediaElement&, double);
void fast_seek_media(HTMLMediaElement&, double);

// FIXME: Handle unbounded media resources.
double media_duration(HTMLMediaElement const&);
bool is_media_paused(HTMLMediaElement const&);
bool is_media_potentially_playing(HTMLMediaElement const&);
void play_media(HTMLMediaElement&, GC::Ref<WebIDL::Promise>);
void play_media_from_user_interaction(HTMLMediaElement&);
void pause_media(HTMLMediaElement&);

double media_playback_rate(HTMLMediaElement const&);
bool can_change_media_playback_rate(HTMLMediaElement const&);
void set_media_playback_rate_from_user(HTMLMediaElement&, double);

bool is_media_muted(HTMLMediaElement const&);
void set_media_muted(HTMLMediaElement&, bool);

bool is_media_playing_audio(HTMLMediaElement const&);

// Defined in Bindings/Rust/src/html/html_media_element.rs.
extern "C" {
bool web_rust_html_media_element_has_video_track(DOM::Node const&);
}

bool is_media_showing_statistics(HTMLMediaElement const&);

CORSSettingAttribute media_cors_setting(HTMLMediaElement const&);
bool media_data_is_cors_cross_origin(HTMLMediaElement const&);

// NB: libweb_rust calls these, see Rust/src/dom/hooks.rs.
bool run_media_step(DOM::Node*, DOM::RustFFI::MediaStep, double argument);

}
