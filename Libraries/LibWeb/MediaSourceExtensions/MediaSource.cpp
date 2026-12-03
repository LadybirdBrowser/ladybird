/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibMedia/MediaSourceExtensions/ISOBMFFByteStreamParser.h>
#include <LibMedia/MediaSourceExtensions/WebMByteStreamParser.h>
#include <LibMediaClient/Client.h>
#include <LibMediaClient/RemotePlaybackManager.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TextTrackList.h>
#include <LibWeb/HTML/TrackEvent.h>
#include <LibWeb/HTML/VideoTrackList.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>

namespace Web::MediaSourceExtensions {

// The kinds of track lists, as Bindings/Rust/src/media_source_extensions/media_source.rs numbers them.
enum class TrackListKind : u8 {
    Audio,
    Video,
    Text,
};

extern "C" {
// Defined in Bindings/Rust/src/media_source_extensions/media_source.rs.
bool web_rust_media_source_ready_state_is_closed(MediaSource const*);
void web_rust_media_source_set_has_ever_been_attached(MediaSource*);
void web_rust_media_source_set_assigned_to_media_element(JSVM*, MediaSource*, HTML::HTMLMediaElement*);
void web_rust_media_source_set_ready_state_to_open_and_fire_sourceopen_event(JSVM*, MediaSource*);
void web_rust_media_source_detach_from_media_element(JSVM*, MediaSource*);

// Declared in Bindings/Rust/src/media_source_extensions/media_source.rs.
bool web_media_source_is_type_supported(FlatPtr type);
void web_media_source_queue_a_media_source_task(HTML::HTMLMediaElement*, GC::Cell*, void (*steps)(JSVM*, void*));
void web_media_source_set_live_seekable_range(HTML::HTMLMediaElement&, bool has_range, double start, double end);
void web_media_source_run_media_element_duration_change(HTML::HTMLMediaElement&, double new_duration);
bool web_media_source_media_element_has_error(HTML::HTMLMediaElement&);
void web_media_source_media_element_update_ready_state(HTML::HTMLMediaElement&);
void web_media_source_media_element_metadata_available(HTML::HTMLMediaElement&);
void* web_media_source_media_element_track_list(HTML::HTMLMediaElement&, TrackListKind);
void web_media_source_media_element_add_track(HTML::HTMLMediaElement&, TrackListKind, void* track);
void web_media_source_media_element_remove_track(HTML::HTMLMediaElement&, TrackListKind, void* track);
void web_media_source_queue_media_element_track_event(HTML::HTMLMediaElement&, TrackListKind, bool added, void* track);
MediaSource* web_media_source_attached_media_source(HTML::HTMLMediaElement&);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

bool MediaSource::ready_state_is_closed() const
{
    return web_rust_media_source_ready_state_is_closed(this);
}

void MediaSource::set_has_ever_been_attached()
{
    web_rust_media_source_set_has_ever_been_attached(this);
}

void MediaSource::set_assigned_to_media_element(HTML::HTMLMediaElement& media_element)
{
    web_rust_media_source_set_assigned_to_media_element(vm_abi(), this, &media_element);
}

void MediaSource::set_ready_state_to_open_and_fire_sourceopen_event()
{
    web_rust_media_source_set_ready_state_to_open_and_fire_sourceopen_event(vm_abi(), this);
}

void MediaSource::detach_from_media_element()
{
    web_rust_media_source_detach_from_media_element(vm_abi(), this);
}

void web_media_source_queue_a_media_source_task(HTML::HTMLMediaElement* media_element, GC::Cell* cell, void (*steps)(JSVM*, void*))
{
    GC::Ptr<DOM::Document> document = nullptr;
    if (media_element)
        document = media_element->document();

    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    HTML::queue_a_task(HTML::Task::Source::Unspecified, HTML::current_event_loop(), document, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(vm_abi(), cell.ptr());
    }));
}

void web_media_source_set_live_seekable_range(HTML::HTMLMediaElement& media_element, bool has_range, double start, double end)
{
    Optional<Media::TimeRanges::Range> range;
    if (has_range)
        range = Media::TimeRanges::Range { AK::Duration::from_seconds_f64(start), AK::Duration::from_seconds_f64(end) };
    media_element.playback_manager().set_live_seekable_range(range);
}

void web_media_source_run_media_element_duration_change(HTML::HTMLMediaElement& media_element, double new_duration)
{
    // NB: The element seeks if its playback position is past the new duration, and that seek reads the seekable ranges,
    //     which the playback manager computes from the duration. So the playback manager gets the new duration first,
    //     but the element compares the position from before the change: The playback manager caps a pending seek's
    //     target at its duration. An infinite duration, a live stream's, is unbounded for the playback manager.
    auto playback_position = media_element.current_playback_position();
    media_element.playback_manager().set_duration(isinf(new_duration) ? AK::Duration::max() : AK::Duration::from_seconds_f64(new_duration));
    media_element.media_source_duration_changed(new_duration, playback_position);
}

bool web_media_source_media_element_has_error(HTML::HTMLMediaElement& media_element)
{
    return media_element.error() != nullptr;
}

void web_media_source_media_element_update_ready_state(HTML::HTMLMediaElement& media_element)
{
    media_element.update_ready_state();
}

void web_media_source_media_element_metadata_available(HTML::HTMLMediaElement& media_element)
{
    // If the HTMLMediaElement's readyState attribute is HAVE_NOTHING, then set the HTMLMediaElement's readyState
    // attribute to HAVE_METADATA.
    // NB: The media data processing steps for when "enough of the media data has been fetched to determine the
    //     duration of the media resource, its dimensions, and other metadata" set the readyState, and also apply to a
    //     media source.
    if (media_element.ready_state() == HTML::HTMLMediaElement::ReadyState::HaveNothing)
        media_element.media_source_metadata_available();
}

void* web_media_source_media_element_track_list(HTML::HTMLMediaElement& media_element, TrackListKind kind)
{
    switch (kind) {
    case TrackListKind::Audio:
        return media_element.audio_tracks().ptr();
    case TrackListKind::Video:
        return media_element.video_tracks().ptr();
    case TrackListKind::Text:
        return media_element.text_tracks().ptr();
    }
    VERIFY_NOT_REACHED();
}

void web_media_source_media_element_add_track(HTML::HTMLMediaElement& media_element, TrackListKind kind, void* track)
{
    if (kind == TrackListKind::Audio)
        media_element.add_audio_track(*static_cast<HTML::AudioTrack*>(track));
    else
        media_element.add_video_track(*static_cast<HTML::VideoTrack*>(track));
}

void web_media_source_media_element_remove_track(HTML::HTMLMediaElement& media_element, TrackListKind kind, void* track)
{
    if (kind == TrackListKind::Audio)
        media_element.remove_audio_track(*static_cast<HTML::AudioTrack*>(track));
    else
        media_element.remove_video_track(*static_cast<HTML::VideoTrack*>(track));
}

template<TrackListKind kind, typename Track>
static void queue_media_element_track_event(HTML::HTMLMediaElement& media_element, bool added, Track& track)
{
    media_element.queue_a_media_element_task(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { track }, added), [](auto& track, auto& added, HTML::HTMLMediaElement& media_element) {
        auto const& type = added ? HTML::EventNames::addtrack : HTML::EventNames::removetrack;
        auto event = HTML::create_track_event(HTML::relevant_realm(media_element), type, track);
        if constexpr (kind == TrackListKind::Audio)
            media_element.audio_tracks()->event_target()->dispatch_event(event);
        else if constexpr (kind == TrackListKind::Video)
            media_element.video_tracks()->event_target()->dispatch_event(event);
        else
            media_element.text_tracks()->event_target()->dispatch_event(event);
    }));
}

void web_media_source_queue_media_element_track_event(HTML::HTMLMediaElement& media_element, TrackListKind kind, bool added, void* track)
{
    switch (kind) {
    case TrackListKind::Audio:
        queue_media_element_track_event<TrackListKind::Audio>(media_element, added, *static_cast<HTML::AudioTrack*>(track));
        return;
    case TrackListKind::Video:
        queue_media_element_track_event<TrackListKind::Video>(media_element, added, *static_cast<HTML::VideoTrack*>(track));
        return;
    case TrackListKind::Text:
        queue_media_element_track_event<TrackListKind::Text>(media_element, added, *static_cast<HTML::TextTrack*>(track));
        return;
    }
}

MediaSource* web_media_source_attached_media_source(HTML::HTMLMediaElement& media_element)
{
    return media_element.attached_media_source().ptr();
}

// https://w3c.github.io/media-source/#dom-mediasource-istypesupported
bool MediaSource::mime_type_is_supported_in_a_byte_stream(MimeSniff::MimeType const& mime_type)
{
    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    if (mime_type.type() != "video" && mime_type.type() != "audio")
        return false;

    using SupportsCodec = bool (*)(StringView, Media::CodecID);
    auto supports_codec = [&]() -> SupportsCodec {
        if (mime_type.subtype() == "webm")
            return Media::MediaSourceExtensions::WebMByteStreamParser::supports_codec;
        if (mime_type.subtype() == "mp4")
            return Media::MediaSourceExtensions::ISOBMFFByteStreamParser::supports_codec;
        return nullptr;
    }();
    // NB: A subtype that no byte stream format handles is the media subtype half of the step above.
    if (!supports_codec)
        return false;

    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    auto codecs_iter = mime_type.parameters().find("codecs"sv);
    if (codecs_iter == mime_type.parameters().end())
        return false;

    auto codec_strings = codecs_iter->value.bytes_as_string_view().split_view(',', SplitBehavior::KeepEmpty);
    if (codec_strings.is_empty())
        return false;

    for (auto codec_string : codec_strings) {
        codec_string = codec_string.trim_whitespace();
        auto codec = Media::parse_codec_parameters_string(codec_string);
        if (!codec.has_value())
            return false;

        // AD-HOC: An underspecified codec string names a family rather than a specific codec, so we cannot confirm
        //         support in this case.
        if (!codec->is_fully_specified())
            return false;

        if (mime_type.type() == "audio" && Media::track_type_from_codec_id(codec->codec_id()) != Media::TrackType::Audio)
            return false;

        if (!supports_codec(codec_string, codec->codec_id()))
            return false;
    }

    // NB: Steps 4 and 5 also ask whether the codecs can be decoded, which the caller answers.
    return true;
}

// https://w3c.github.io/media-source/#dom-mediasource-istypesupported
bool web_media_source_is_type_supported(FlatPtr raw_type)
{
    auto type = Utf16String::from_raw(raw_type);

    // 1. If type is an empty string, then return false.
    if (type.is_empty())
        return false;

    // 2. If type does not contain a valid MIME type string, then return false.
    auto mime_type = MimeSniff::MimeType::parse(type.utf16_view());
    if (!mime_type.has_value())
        return false;

    // 3. If type contains a media type or media subtype that the MediaSource does not support, then return false.
    // 4. If type contains a codec that the MediaSource does not support, then return false.
    // 5. If the MediaSource does not support the specified combination of media type, media subtype, and codecs then
    //    return false.
    if (!MediaSource::mime_type_is_supported_in_a_byte_stream(*mime_type))
        return false;

    auto media_client = MediaClient::Client::acquire();
    if (media_client.is_error())
        return false;
    if (!media_client.value()->query_decoder_capabilities(mime_type->parameters().get("codecs"sv)->bytes_as_string_view()).has_value())
        return false;

    // 6. Return true.
    return true;
}

}
