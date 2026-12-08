/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibUnicode/Locale.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>

// NB: The audio and video tracks and their lists are implemented in Bindings/Rust/src/html/, and these are the C++
//     sides of them.

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/media_track.rs.
GC::Cell* web_rust_media_track_media_element(void* track);
TrackInPlaybackManager web_rust_media_track_track_in_playback_manager(void* track);
void web_rust_media_track_set_id(void* track, FlatPtr id);

// Defined in Bindings/Rust/src/html/audio_track.rs and video_track.rs.
void* web_rust_audio_track_create(GC::Cell* media_element, TrackInPlaybackManager track, FlatPtr id, u8 kind, FlatPtr label, FlatPtr language);
bool web_rust_audio_track_enabled(void* track);
void web_rust_audio_track_set_enabled(void* track, bool);
void* web_rust_video_track_create(GC::Cell* media_element, TrackInPlaybackManager track, FlatPtr id, u8 kind, FlatPtr label, FlatPtr language);
bool web_rust_video_track_selected(void* track);
void web_rust_video_track_set_selected(void* track, bool);
void web_rust_video_track_unselect_the_other_tracks_in_the_media_element(void* track, void* media_element_video_tracks);

// Defined in Bindings/Rust/src/html/audio_track_list.rs and video_track_list.rs.
#define WEB_RUST_TRACK_LIST_FUNCTIONS(snake_name)                            \
    void* web_rust_##snake_name##_list_create(GC::Cell* media_element);      \
    GC::Cell* web_rust_##snake_name##_list_event_target(void* list);         \
    void web_rust_##snake_name##_list_add_track(void* list, void* track);    \
    bool web_rust_##snake_name##_list_remove_track(void* list, void* track); \
    void web_rust_##snake_name##_list_remove_all_tracks(void* list);         \
    size_t web_rust_##snake_name##_list_length(void* list);                  \
    void* web_rust_##snake_name##_list_item(void* list, size_t index);
WEB_RUST_TRACK_LIST_FUNCTIONS(audio_track)
WEB_RUST_TRACK_LIST_FUNCTIONS(video_track)
#undef WEB_RUST_TRACK_LIST_FUNCTIONS
bool web_rust_audio_track_list_has_enabled_track(void* list);
i32 web_rust_video_track_list_selected_index(void* list);

// Declared in Bindings/Rust/src/html/media_track.rs, audio_track.rs and video_track.rs.
void web_html_media_element_queue_track_list_change_event(HTMLMediaElement&, DOM::EventTarget& list);
void web_html_media_element_update_representation(HTMLMediaElement&);
void web_html_media_element_audio_track_enabled_changed(HTMLMediaElement&, AudioTrack&, bool enabled);
void web_html_media_element_video_track_selected_changed(HTMLMediaElement&, VideoTrack&, bool selected);

// Declared in Bindings/Rust/src/media_source_extensions/source_buffer.rs, with the kinds of track lists that
// media_source.rs numbers.
void* web_html_media_element_create_media_track(HTMLMediaElement&, u8 kind, MediaClient::RustFFI::FfiTrack const*);
}

static void* to_abi(Bindings::RustInterfaceCell const* cell)
{
    return const_cast<Bindings::RustInterfaceCell*>(cell);
}

template<typename Track>
static GC::Ref<Track> create_track(void* (*create)(GC::Cell*, TrackInPlaybackManager, FlatPtr, u8, FlatPtr, FlatPtr), GC::Ref<HTMLMediaElement> media_element, MediaClient::Track const& track)
{
    auto id = Utf16String::number(track.identifier());

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
    // The AudioTrack language and VideoTrack language attributes must return the BCP 47 language tag of the language
    // of the track, if it has one, or the empty string otherwise. If the user agent is not able to express that language
    // as a BCP 47 language tag (for example because the language information in the media resource's format is a free-form
    // string without a defined interpretation), then the method must return the empty string, as if the track had no
    // language.
    auto track_language = track.language();
    auto language = [&] {
        auto locale = Unicode::parse_unicode_locale_id(track_language.utf16_view());
        if (!locale.has_value())
            return Utf16String {};
        auto language = locale->to_utf16_string();
        // NOTE: We specifically want to exclude "und" here, as RFC 5646 says:
        //
        //     The 'und' (Undetermined) primary language subtag identifies linguistic content whose language is not
        //     determined. This subtag SHOULD NOT be used unless a language tag is required and language information is
        //     not available or cannot be determined.  Omitting the language tag (where permitted) is preferred.  The 'und'
        //     subtag might be useful for protocols that require a language tag to be provided or where a primary language
        //     subtag is required (such as in "und-Latn").  The 'und' subtag MAY also be useful when matching language tags
        //     in certain situations.
        //
        // Matroska's TrackEntry->Language element is required, and will use "und" as a placeholder as mentioned above. We
        // don't want to return anything when that placeholder is found:
        if (language == "und"_utf16)
            return Utf16String {};
        return language;
    }();

    TrackInPlaybackManager track_in_playback_manager {
        .identifier = track.identifier(),
        .video_pixel_width = track.video_data().pixel_width,
        .video_pixel_height = track.video_data().pixel_height,
    };
    return *static_cast<Track*>(create(media_element.ptr(), track_in_playback_manager, id.raw_identity(), track.kind(), track.label().raw_identity(), language.raw_identity()));
}

HTMLMediaElement& MediaTrackBase::media_element() const
{
    return static_cast<HTMLMediaElement&>(*web_rust_media_track_media_element(to_abi(this)));
}

TrackInPlaybackManager MediaTrackBase::track_in_playback_manager() const
{
    return web_rust_media_track_track_in_playback_manager(to_abi(this));
}

void MediaTrackBase::set_id(Utf16View id)
{
    web_rust_media_track_set_id(to_abi(this), Utf16String::from_utf16(id).raw_identity());
}

GC::Ref<AudioTrack> AudioTrack::create(GC::Ref<HTMLMediaElement> media_element, MediaClient::Track const& track)
{
    return create_track<AudioTrack>(web_rust_audio_track_create, media_element, track);
}

bool AudioTrack::enabled() const
{
    return web_rust_audio_track_enabled(to_abi(this));
}

void AudioTrack::set_enabled(bool enabled)
{
    web_rust_audio_track_set_enabled(to_abi(this), enabled);
}

GC::Ref<VideoTrack> VideoTrack::create(GC::Ref<HTMLMediaElement> media_element, MediaClient::Track const& track)
{
    return create_track<VideoTrack>(web_rust_video_track_create, media_element, track);
}

bool VideoTrack::selected() const
{
    return web_rust_video_track_selected(to_abi(this));
}

void VideoTrack::set_selected(bool selected)
{
    web_rust_video_track_set_selected(to_abi(this), selected);
}

void VideoTrack::unselect_the_other_tracks_in_the_media_element(VideoTrackList& media_element_video_tracks)
{
    web_rust_video_track_unselect_the_other_tracks_in_the_media_element(to_abi(this), to_abi(&media_element_video_tracks));
}

#define WEB_RUST_TRACK_LIST_SHELL(Name, snake_name)                                                      \
    GC::Ref<Name##List> Name##List::create(GC::Ptr<HTMLMediaElement> media_element)                      \
    {                                                                                                    \
        return *static_cast<Name##List*>(web_rust_##snake_name##_list_create(media_element.ptr()));      \
    }                                                                                                    \
    GC::Ref<DOM::EventTarget> Name##List::event_target() const                                           \
    {                                                                                                    \
        return static_cast<DOM::EventTarget&>(*web_rust_##snake_name##_list_event_target(to_abi(this))); \
    }                                                                                                    \
    void Name##List::add_track(GC::Ref<Name> track)                                                      \
    {                                                                                                    \
        web_rust_##snake_name##_list_add_track(to_abi(this), track.ptr());                               \
    }                                                                                                    \
    bool Name##List::remove_track(Name& track)                                                           \
    {                                                                                                    \
        return web_rust_##snake_name##_list_remove_track(to_abi(this), &track);                          \
    }                                                                                                    \
    void Name##List::remove_all_tracks()                                                                 \
    {                                                                                                    \
        web_rust_##snake_name##_list_remove_all_tracks(to_abi(this));                                    \
    }                                                                                                    \
    size_t Name##List::length() const                                                                    \
    {                                                                                                    \
        return web_rust_##snake_name##_list_length(to_abi(this));                                        \
    }                                                                                                    \
    GC::Ref<Name> Name##List::item(size_t index) const                                                   \
    {                                                                                                    \
        return *static_cast<Name*>(web_rust_##snake_name##_list_item(to_abi(this), index));              \
    }
WEB_RUST_TRACK_LIST_SHELL(AudioTrack, audio_track)
WEB_RUST_TRACK_LIST_SHELL(VideoTrack, video_track)
#undef WEB_RUST_TRACK_LIST_SHELL

bool AudioTrackList::has_enabled_track() const
{
    return web_rust_audio_track_list_has_enabled_track(to_abi(this));
}

i32 VideoTrackList::selected_index() const
{
    return web_rust_video_track_list_selected_index(to_abi(this));
}

void web_html_media_element_queue_track_list_change_event(HTMLMediaElement& element, DOM::EventTarget& list)
{
    element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { list }), [](auto& list, HTMLMediaElement& element) {
        list->dispatch_event(DOM::Event::create(EventNames::change, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element))));
    }));
}

void web_html_media_element_update_representation(HTMLMediaElement& element)
{
    element.update_representation();
}

void web_html_media_element_audio_track_enabled_changed(HTMLMediaElement& element, AudioTrack& audio_track, bool enabled)
{
    element.set_audio_track_enabled(audio_track, enabled);
}

void web_html_media_element_video_track_selected_changed(HTMLMediaElement& element, VideoTrack& video_track, bool selected)
{
    // AD-HOC: Inform the element node that we have (un)selected a video track for layout.
    element.set_selected_video_track(selected ? &video_track : nullptr);
}

void* web_html_media_element_create_media_track(HTMLMediaElement& media_element, u8 kind, MediaClient::RustFFI::FfiTrack const* track)
{
    // NB: The MediaTrackBase constructor assigns the language and the label.
    if (kind == 0)
        return AudioTrack::create(media_element, MediaClient::Track::from_ffi(*track)).ptr();
    return VideoTrack::create(media_element, MediaClient::Track::from_ffi(*track)).ptr();
}

}
