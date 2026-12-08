/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/CodecParameters.h>
#include <LibWeb/MediaCapabilitiesAPI/MediaCapabilities.h>
#include <LibWeb/MediaClient/RustFFI.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::MediaCapabilitiesAPI {

extern "C" {
// Defined in Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
void* web_rust_media_capabilities_create();

// Called by Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
bool web_media_capabilities_is_valid_mime_type(size_t content_type, bool is_video);
}

GC::Ref<MediaCapabilities> MediaCapabilities::create()
{
    return *static_cast<MediaCapabilities*>(web_rust_media_capabilities_create());
}

// https://w3c.github.io/media-capabilities/#check-mime-type-validity
static bool check_mime_type_validity(MimeSniff::MimeType const& mime_type, Media::TrackType media)
{
    // 1. If the type of mimeType per [RFC9110] is neither media nor application, return false.
    auto media_name = media == Media::TrackType::Audio ? "audio"sv : "video"sv;
    if (mime_type.type() != media_name && mime_type.type() != "application"sv)
        return false;

    auto container_codecs = MediaClient::RustFFI::media_client_file_container_codecs(mime_type.type().bytes(), mime_type.subtype().bytes());
    if (container_codecs == MediaClient::RustFFI::FileContainerCodecs::NotAFileContainer)
        return true;

    auto container_implies_its_codec = container_codecs == MediaClient::RustFFI::FileContainerCodecs::ImpliedByTheContainer;

    // 2. If the combined type and subtype members of mimeType allow a single media codec and the parameters
    //    member of mimeType is not empty, return false.
    if (container_implies_its_codec && !mime_type.parameters().is_empty())
        return false;

    // 3. If the combined type and subtype members of mimeType allow multiple media codecs, run the following
    //    steps:
    if (!container_implies_its_codec) {
        //     1. If the parameters member of mimeType does not contain a single key named "codecs", return false.
        if (mime_type.parameters().size() != 1)
            return false;
        auto codecs = mime_type.parameters().find("codecs"sv);
        if (codecs == mime_type.parameters().end())
            return false;

        //     2. If the value of mimeType.parameters["codecs"] does not describe a single media codec, return
        //        false.
        auto codec_string = codecs->value.bytes_as_string_view().trim_whitespace();
        if (codec_string.is_empty())
            return false;
        auto codec_string_separators = codec_string.count(',');
        if (codec_string_separators > 0)
            return false;
        auto codec = Media::parse_codec_parameters_string(codec_string);
        if (codec.has_value() && Media::track_type_from_codec_id(codec->codec_id()) != media)
            return false;
    }

    // 4. Return true.
    return true;
}

// https://w3c.github.io/media-capabilities/#valid-audio-mime-type
static bool is_valid_audio_mime_type(Utf16View string)
{
    // 1. Let mimeType be the result of running parse a MIME type with configuration's contentType.
    auto mime_type = MimeSniff::MimeType::parse(string);

    // 2. If mimeType is failure, return false.
    if (!mime_type.has_value())
        return false;

    // 3. Return the result of running check MIME type validity with mimeType and audio.
    return check_mime_type_validity(*mime_type, Media::TrackType::Audio);
}

// https://w3c.github.io/media-capabilities/#valid-video-mime-type
static bool is_valid_video_mime_type(Utf16View string)
{
    // 1. Let mimeType be the result of running parse a MIME type with configuration's contentType.
    auto mime_type = MimeSniff::MimeType::parse(string);

    // 2. If mimeType is failure, return false.
    if (!mime_type.has_value())
        return false;

    // 3. Return the result of running check MIME type validity with mimeType and video.
    return check_mime_type_validity(*mime_type, Media::TrackType::Video);
}

bool web_media_capabilities_is_valid_mime_type(size_t content_type, bool is_video)
{
    auto string = Utf16String::from_raw(content_type);
    return is_video ? is_valid_video_mime_type(string) : is_valid_audio_mime_type(string);
}

}
