/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibUnicode/Locale.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/MediaSourceExtensions/SourceBuffer.h>

// NB: The audio and video tracks and their lists are implemented in Bindings/Rust/src/html/, and these are the C++
//     sides of them.

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/media_track.rs.
GC::Cell* web_rust_media_track_media_element(void* track);
Media::Track const* web_rust_media_track_track_in_playback_manager(void* track);
void web_rust_media_track_set_id(void* track, FlatPtr id);
void web_rust_media_track_set_kind(void* track, u8 kind);
GC::Cell* web_rust_media_track_source_buffer(void* track);
void web_rust_media_track_set_source_buffer(void* track, GC::Cell* source_buffer);

// Defined in Bindings/Rust/src/html/audio_track.rs and video_track.rs.
void* web_rust_audio_track_create(JSVM*, GC::Cell* media_element, Media::Track* track, FlatPtr id, u8 kind, FlatPtr label, FlatPtr language);
bool web_rust_audio_track_enabled(void* track);
void web_rust_audio_track_set_enabled(void* track, bool);
void* web_rust_video_track_create(JSVM*, GC::Cell* media_element, Media::Track* track, FlatPtr id, u8 kind, FlatPtr label, FlatPtr language);
bool web_rust_video_track_selected(void* track);
void web_rust_video_track_set_selected(void* track, bool);
void web_rust_video_track_unselect_the_other_tracks_in_the_media_element(void* track, void* media_element_video_tracks);

// Defined in Bindings/Rust/src/html/audio_track_list.rs and video_track_list.rs.
#define WEB_RUST_TRACK_LIST_FUNCTIONS(snake_name)                                   \
    void* web_rust_##snake_name##_list_create(JSVM*, GC::Cell* media_element);      \
    GC::Cell* web_rust_##snake_name##_list_event_target(void* list);                \
    void web_rust_##snake_name##_list_add_track(JSVM*, void* list, void* track);    \
    bool web_rust_##snake_name##_list_remove_track(JSVM*, void* list, void* track); \
    void web_rust_##snake_name##_list_remove_all_tracks(JSVM*, void* list);         \
    size_t web_rust_##snake_name##_list_length(void* list);                         \
    void* web_rust_##snake_name##_list_item(void* list, size_t index);
WEB_RUST_TRACK_LIST_FUNCTIONS(audio_track)
WEB_RUST_TRACK_LIST_FUNCTIONS(video_track)
#undef WEB_RUST_TRACK_LIST_FUNCTIONS
bool web_rust_audio_track_list_has_enabled_track(void* list);
i32 web_rust_video_track_list_selected_index(void* list);

// Declared in Bindings/Rust/src/html/media_track.rs, audio_track.rs and video_track.rs.
void web_media_track_destroy(Media::Track*);
void web_html_media_element_queue_track_list_change_event(HTMLMediaElement&, DOM::EventTarget& list);
void web_html_media_element_update_representation(HTMLMediaElement&);
void web_html_media_element_audio_track_enabled_changed(HTMLMediaElement&, AudioTrack&, bool enabled);
void web_html_media_element_video_track_selected_changed(HTMLMediaElement&, VideoTrack&, bool selected, VideoTrack* previously_selected_track);
void web_html_media_element_video_track_unselected_by_other_track(HTMLMediaElement&, VideoTrack& previously_selected_track);
}

static void* to_abi(Bindings::RustInterfaceCell const* cell)
{
    return const_cast<Bindings::RustInterfaceCell*>(cell);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

template<typename Track>
static GC::Ref<Track> create_track(void* (*create)(JSVM*, GC::Cell*, Media::Track*, FlatPtr, u8, FlatPtr, FlatPtr), GC::Ref<HTMLMediaElement> media_element, Media::Track const& track)
{
    auto id = Utf16String::number(track.identifier());

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
    // The AudioTrack language and VideoTrack language attributes must return the BCP 47 language tag of the language
    // of the track, if it has one, or the empty string otherwise. If the user agent is not able to express that language
    // as a BCP 47 language tag (for example because the language information in the media resource's format is a free-form
    // string without a defined interpretation), then the method must return the empty string, as if the track had no
    // language.
    auto language = [&] {
        auto locale = Unicode::parse_unicode_locale_id(track.language().utf16_view());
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

    // NB: The track owns the copy of the Media::Track, and frees it with web_media_track_destroy().
    return *static_cast<Track*>(create(vm_abi(), media_element.ptr(), new Media::Track(track), id.raw_identity(), to_underlying(track.kind()), track.label().raw_identity(), language.raw_identity()));
}

HTMLMediaElement& MediaTrackBase::media_element() const
{
    return static_cast<HTMLMediaElement&>(*web_rust_media_track_media_element(to_abi(this)));
}

Media::Track const& MediaTrackBase::track_in_playback_manager() const
{
    return *web_rust_media_track_track_in_playback_manager(to_abi(this));
}

void MediaTrackBase::set_id(Utf16View id)
{
    web_rust_media_track_set_id(to_abi(this), Utf16String::from_utf16(id).raw_identity());
}

void MediaTrackBase::set_kind(Media::Track::Kind kind)
{
    web_rust_media_track_set_kind(to_abi(this), to_underlying(kind));
}

GC::Ptr<MediaSourceExtensions::SourceBuffer> MediaTrackBase::source_buffer_in_attached_media_source() const
{
    auto* source_buffer = static_cast<MediaSourceExtensions::SourceBuffer*>(web_rust_media_track_source_buffer(to_abi(this)));
    if (!source_buffer || source_buffer->media_source() != media_element().attached_media_source())
        return nullptr;
    return source_buffer;
}

void MediaTrackBase::set_source_buffer(Badge<MediaSourceExtensions::SourceBuffer>, MediaSourceExtensions::SourceBuffer& source_buffer)
{
    web_rust_media_track_set_source_buffer(to_abi(this), &source_buffer);
}

void MediaTrackBase::clear_source_buffer(Badge<MediaSourceExtensions::MediaSource>)
{
    web_rust_media_track_set_source_buffer(to_abi(this), nullptr);
}

GC::Ref<AudioTrack> AudioTrack::create(GC::Ref<HTMLMediaElement> media_element, Media::Track const& track)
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

GC::Ref<VideoTrack> VideoTrack::create(GC::Ref<HTMLMediaElement> media_element, Media::Track const& track)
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

#define WEB_RUST_TRACK_LIST_SHELL(Name, snake_name)                                                           \
    GC::Ref<Name##List> Name##List::create(GC::Ptr<HTMLMediaElement> media_element)                           \
    {                                                                                                         \
        return *static_cast<Name##List*>(web_rust_##snake_name##_list_create(vm_abi(), media_element.ptr())); \
    }                                                                                                         \
    GC::Ref<DOM::EventTarget> Name##List::event_target() const                                                \
    {                                                                                                         \
        return static_cast<DOM::EventTarget&>(*web_rust_##snake_name##_list_event_target(to_abi(this)));      \
    }                                                                                                         \
    void Name##List::add_track(GC::Ref<Name> track)                                                           \
    {                                                                                                         \
        web_rust_##snake_name##_list_add_track(vm_abi(), to_abi(this), track.ptr());                          \
    }                                                                                                         \
    bool Name##List::remove_track(Name& track)                                                                \
    {                                                                                                         \
        return web_rust_##snake_name##_list_remove_track(vm_abi(), to_abi(this), &track);                     \
    }                                                                                                         \
    void Name##List::remove_all_tracks()                                                                      \
    {                                                                                                         \
        web_rust_##snake_name##_list_remove_all_tracks(vm_abi(), to_abi(this));                               \
    }                                                                                                         \
    size_t Name##List::length() const                                                                         \
    {                                                                                                         \
        return web_rust_##snake_name##_list_length(to_abi(this));                                             \
    }                                                                                                         \
    GC::Ref<Name> Name##List::item(size_t index) const                                                        \
    {                                                                                                         \
        return *static_cast<Name*>(web_rust_##snake_name##_list_item(to_abi(this), index));                   \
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

void web_media_track_destroy(Media::Track* track)
{
    delete track;
}

void web_html_media_element_queue_track_list_change_event(HTMLMediaElement& element, DOM::EventTarget& list)
{
    element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { list }), [](auto& list, HTMLMediaElement& element) {
        list->dispatch_event(DOM::Event::create(EventNames::change, HighResolutionTime::current_high_resolution_time(relevant_global_object(element))));
    }));
}

void web_html_media_element_update_representation(HTMLMediaElement& element)
{
    element.update_representation();
}

void web_html_media_element_audio_track_enabled_changed(HTMLMediaElement& element, AudioTrack& audio_track, bool enabled)
{
    element.set_audio_track_enabled(audio_track, enabled);

    if (auto source_buffer = audio_track.source_buffer_in_attached_media_source())
        element.attached_media_source()->audio_track_enabled_changed(*source_buffer, enabled);
}

void web_html_media_element_video_track_selected_changed(HTMLMediaElement& element, VideoTrack& video_track, bool selected, VideoTrack* previously_selected_track)
{
    // AD-HOC: Inform the element node that we have (un)selected a video track for layout.
    element.set_selected_video_track(selected ? &video_track : nullptr);

    if (auto source_buffer = video_track.source_buffer_in_attached_media_source()) {
        GC::Ptr<MediaSourceExtensions::SourceBuffer> previously_selected_track_source_buffer;
        if (previously_selected_track) {
            previously_selected_track_source_buffer = previously_selected_track->source_buffer_in_attached_media_source();
            VERIFY(previously_selected_track_source_buffer);
        }

        GC::Ptr<MediaSourceExtensions::SourceBuffer> newly_selected_track_source_buffer;
        if (selected)
            newly_selected_track_source_buffer = source_buffer;

        element.attached_media_source()->selected_video_track_changed(previously_selected_track_source_buffer, newly_selected_track_source_buffer);
    }
}

void web_html_media_element_video_track_unselected_by_other_track(HTMLMediaElement& element, VideoTrack& previously_selected_track)
{
    if (auto previously_selected_track_source_buffer = previously_selected_track.source_buffer_in_attached_media_source())
        element.attached_media_source()->selected_video_track_changed(previously_selected_track_source_buffer, nullptr);
}

}
