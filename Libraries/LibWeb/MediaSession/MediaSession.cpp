/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaSession/ActiveMediaSessionTracker.h>
#include <LibWeb/MediaSession/MediaMetadata.h>
#include <LibWeb/MediaSession/MediaSession.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::MediaSession {

extern "C" {
// Defined in Bindings/Rust/src/media_session/.
MediaSession* web_rust_media_session_of_window(HTML::Window*);
MediaMetadata* web_rust_media_session_metadata(MediaSession const*);
Bindings::MediaSessionPlaybackState web_rust_media_session_playback_state(MediaSession const*);
bool web_rust_media_session_position_state(MediaSession const*, double* duration, double* playback_rate, double* position, i64* last_position_updated_time);
WebIDL::CallbackType* web_rust_media_session_action_handler(MediaSession const*, Bindings::MediaSessionAction);
void web_rust_media_session_run_action_handler(MediaSession const*, MediaSession::ActionDetails const*);
size_t web_rust_media_session_action_to_string(Bindings::MediaSessionAction);
u32 web_rust_media_session_supported_actions(MediaSession const*);
size_t web_rust_media_metadata_title(MediaMetadata const*);
size_t web_rust_media_metadata_artist(MediaMetadata const*);
size_t web_rust_media_metadata_album(MediaMetadata const*);
u64 web_rust_media_metadata_artwork_version(MediaMetadata const*);
void web_rust_media_metadata_for_each_artwork_image(MediaMetadata const*, void* context, void (*callback)(void*, size_t src, size_t sizes));

// Called by Bindings/Rust/src/media_session/media_session.rs.
void web_media_session_state_changed(HTML::Window*);
i64 web_media_session_monotonic_now();
}

void web_media_session_state_changed(HTML::Window* window)
{
    window->page().active_media_session_tracker().mark_dirty();
}

i64 web_media_session_monotonic_now()
{
    return MonotonicTime::now().nanoseconds();
}

GC::Ref<MediaSession> MediaSession::of_window(HTML::Window& window)
{
    return *web_rust_media_session_of_window(&window);
}

GC::Ptr<MediaMetadata> MediaSession::metadata() const
{
    return web_rust_media_session_metadata(this);
}

Bindings::MediaSessionPlaybackState MediaSession::playback_state() const
{
    return web_rust_media_session_playback_state(this);
}

Optional<MediaSessionPositionState> MediaSession::position_state() const
{
    double duration = 0;
    double playback_rate = 0;
    double position = 0;
    i64 last_position_updated_time = 0;
    if (!web_rust_media_session_position_state(this, &duration, &playback_rate, &position, &last_position_updated_time))
        return {};
    return MediaSessionPositionState { duration, playback_rate, position, MonotonicTime {} + AK::Duration::from_nanoseconds(last_position_updated_time) };
}

GC::Ptr<WebIDL::CallbackType> MediaSession::action_handler(Bindings::MediaSessionAction action) const
{
    return web_rust_media_session_action_handler(this, action);
}

// NB: Bindings/Rust/src/media_session/media_session.rs numbers the actions in this order, and lays the details out
//     like this.
static_assert(to_underlying(Bindings::MediaSessionAction::Voiceactivity) == 16);
static_assert(sizeof(Bindings::MediaSessionAction) == 1);
static_assert(offsetof(MediaSession::ActionDetails, fast_seek) == 4);
static_assert(offsetof(MediaSession::ActionDetails, seek_offset) == 8);
static_assert(offsetof(MediaSession::ActionDetails, seek_time) == 16);

void MediaSession::run_action_handler(ActionDetails const& details) const
{
    web_rust_media_session_run_action_handler(this, &details);
}

Utf16String MediaSession::action_to_string(Bindings::MediaSessionAction action)
{
    return Utf16String::adopt_raw(web_rust_media_session_action_to_string(action));
}

Vector<Bindings::MediaSessionAction> MediaSession::supported_actions() const
{
    Vector<Bindings::MediaSessionAction> actions;
    auto mask = web_rust_media_session_supported_actions(this);
    for (u8 action = 0; action < 32; ++action) {
        if (mask & (1u << action))
            actions.append(static_cast<Bindings::MediaSessionAction>(action));
    }
    return actions;
}

Utf16String MediaMetadata::title() const
{
    return Utf16String::adopt_raw(web_rust_media_metadata_title(this));
}

Utf16String MediaMetadata::artist() const
{
    return Utf16String::adopt_raw(web_rust_media_metadata_artist(this));
}

Utf16String MediaMetadata::album() const
{
    return Utf16String::adopt_raw(web_rust_media_metadata_album(this));
}

u64 MediaMetadata::artwork_version() const
{
    return web_rust_media_metadata_artwork_version(this);
}

Vector<ArtworkImage> MediaMetadata::artwork_images() const
{
    Vector<ArtworkImage> images;
    web_rust_media_metadata_for_each_artwork_image(this, &images, [](void* context, size_t src, size_t sizes) {
        static_cast<Vector<ArtworkImage>*>(context)->append({ Utf16String::adopt_raw(src), Utf16String::adopt_raw(sizes) });
    });
    return images;
}

}
