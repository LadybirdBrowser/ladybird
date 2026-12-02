/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Psychpsyo <psychpsyo@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Promise.h>
#include <LibGC/Weak.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibMedia/MediaSupport.h>
#include <LibMediaClient/Client.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibWeb/MediaCapabilitiesAPI/MediaCapabilities.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::MediaCapabilitiesAPI {

using MediaDecodingType = Bindings::MediaDecodingType;
using DecoderCapabilitiesPromise = Core::Promise<Optional<Media::DecoderCapabilities>>;

extern "C" {
// Defined in Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
void* web_rust_media_capabilities_create(JSVM*);
void web_rust_media_capabilities_decoding_capabilities_answered(JSVM*, MediaCapabilities*, u64 request, bool supported, bool smooth, bool power_efficient);

// Called by Bindings/Rust/src/media_capabilities_api/media_capabilities.rs.
bool web_media_capabilities_is_valid_mime_type(size_t content_type, bool is_video);
void web_media_capabilities_request_decoding_capabilities(MediaCapabilities*, u64 request, size_t video_content_type, size_t audio_content_type, MediaDecodingType);
}

GC::Ref<MediaCapabilities> MediaCapabilities::create()
{
    return *static_cast<MediaCapabilities*>(web_rust_media_capabilities_create(JS::HostABI::vm_to_abi(JS::VM::the())));
}

// https://w3c.github.io/media-capabilities/#check-mime-type-validity
static bool check_mime_type_validity(MimeSniff::MimeType const& mime_type, Media::TrackType media)
{
    // 1. If the type of mimeType per [RFC9110] is neither media nor application, return false.
    auto media_name = media == Media::TrackType::Audio ? "audio"sv : "video"sv;
    if (mime_type.type() != media_name && mime_type.type() != "application"sv)
        return false;

    auto container = Media::container_mime_type_from_mime_type(mime_type.type(), mime_type.subtype());
    if (!container.has_value())
        return true;

    auto implied_codec = Media::codec_implied_by_file_container(*container);

    // 2. If the combined type and subtype members of mimeType allow a single media codec and the parameters
    //    member of mimeType is not empty, return false.
    if (implied_codec.has_value() && !mime_type.parameters().is_empty())
        return false;

    // 3. If the combined type and subtype members of mimeType allow multiple media codecs, run the following
    //    steps:
    if (!implied_codec.has_value()) {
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

static NonnullRefPtr<DecoderCapabilitiesPromise> unsupported()
{
    return DecoderCapabilitiesPromise::resolved(Optional<Media::DecoderCapabilities> {});
}

static NonnullRefPtr<DecoderCapabilitiesPromise> request_file_decoding_capabilities(MimeSniff::MimeType const& mime_type)
{
    auto media_client = MediaClient::Client::acquire();
    if (media_client.is_error())
        return unsupported();
    return media_client.value()->request_file_media_support(mime_type.type(), mime_type.subtype(), mime_type.parameters().get("codecs"sv))->map<Optional<Media::DecoderCapabilities>>([](Media::MediaSupportInfo& support) -> Optional<Media::DecoderCapabilities> {
        // AD-HOC: An inexact answer is treated as unsupported, as Chromium does.
        if (support.support != Media::MediaSupport::Probably)
            return {};
        return support.capabilities;
    });
}

static NonnullRefPtr<DecoderCapabilitiesPromise> request_media_source_decoding_capabilities(MimeSniff::MimeType const& mime_type)
{
    if (!MediaSourceExtensions::MediaSource::mime_type_is_supported_in_a_byte_stream(mime_type))
        return unsupported();

    auto media_client = MediaClient::Client::acquire();
    if (media_client.is_error())
        return unsupported();
    return media_client.value()->request_decoder_capabilities(mime_type.parameters().get("codecs"sv)->bytes_as_string_view());
}

// https://w3c.github.io/media-capabilities/#check-mime-type-support
// AD-HOC: The spec answers only supported or unsupported, leaving steps 6 and 7 of "Create a
//         MediaCapabilitiesDecodingInfo" to determine smoothness and power efficiency by unspecified means.
//         LibMedia answers all three from one query, so the capabilities are returned here instead.
static NonnullRefPtr<DecoderCapabilitiesPromise> check_mime_type_support(Utf16View content_type, Media::TrackType media, MediaDecodingType decoding_type)
{
    // 1. If encodingOrDecodingType is webrtc and mimeType is not one that is used with RTP [...], return
    //    unsupported.
    // FIXME: No RTP payload formats are supported, so every webrtc configuration is rejected here.
    if (decoding_type == MediaDecodingType::Webrtc)
        return unsupported();

    // FIXME: 2. If colorGamut is present and is not valid for mimeType, return unsupported.
    // FIXME: 3. If transferFunction is present and is not valid for mimeType, return unsupported.

    // 4. If mimeType is not supported by the user agent, return unsupported.
    // AD-HOC: A media-source content type is supported exactly when MediaSource.isTypeSupported() accepts it,
    //         and a file content type when canPlayType() answers "probably" for it.
    // 5. Return supported.
    auto mime_type = MimeSniff::MimeType::parse(content_type);
    if (!mime_type.has_value())
        return unsupported();

    // AD-HOC: The algorithm takes media but consults it only in step 1, so nothing rejects a codec of the
    //         wrong kind. See https://github.com/w3c/media-capabilities/issues/261.
    if (auto codecs = mime_type->parameters().get("codecs"sv); codecs.has_value()) {
        auto codec = Media::parse_codec_parameters_string(codecs->bytes_as_string_view().trim_whitespace());
        if (!codec.has_value())
            return unsupported();
        if (Media::track_type_from_codec_id(codec->codec_id()) != media)
            return unsupported();
    }

    if (decoding_type == MediaDecodingType::MediaSource)
        return request_media_source_decoding_capabilities(*mime_type);
    return request_file_decoding_capabilities(*mime_type);
}

static NonnullRefPtr<DecoderCapabilitiesPromise> combine_capability_answers(NonnullRefPtr<DecoderCapabilitiesPromise> const& video_capabilities, NonnullRefPtr<DecoderCapabilitiesPromise> const& audio_capabilities)
{
    struct Answers : public RefCounted<Answers> {
        Optional<Optional<Media::DecoderCapabilities>> video;
        Optional<Optional<Media::DecoderCapabilities>> audio;
    };
    auto answers = make_ref_counted<Answers>();
    auto result = DecoderCapabilitiesPromise::construct();

    auto resolve_if_complete = [answers, result] {
        if (!answers->video.has_value() || !answers->audio.has_value())
            return;
        auto const& video = *answers->video;
        auto const& audio = *answers->audio;
        if (!video.has_value() || !audio.has_value()) {
            result->resolve(Optional<Media::DecoderCapabilities> {});
            return;
        }
        result->resolve(Optional<Media::DecoderCapabilities> { Media::DecoderCapabilities {
            .smooth = video->smooth && audio->smooth,
            .power_efficient = video->power_efficient && audio->power_efficient,
        } });
    };
    video_capabilities
        ->when_resolved([answers, resolve_if_complete](Optional<Media::DecoderCapabilities>& capabilities) {
            answers->video = capabilities;
            resolve_if_complete();
        })
        .when_rejected([answers, resolve_if_complete](Error&) {
            answers->video = Optional<Media::DecoderCapabilities> {};
            resolve_if_complete();
        });
    audio_capabilities
        ->when_resolved([answers, resolve_if_complete](Optional<Media::DecoderCapabilities>& capabilities) {
            answers->audio = capabilities;
            resolve_if_complete();
        })
        .when_rejected([answers, resolve_if_complete](Error&) {
            answers->audio = Optional<Media::DecoderCapabilities> {};
            resolve_if_complete();
        });
    return result;
}

// https://w3c.github.io/media-capabilities/#create-a-mediacapabilitiesdecodinginfo
static NonnullRefPtr<DecoderCapabilitiesPromise> request_media_decoding_capabilities(Optional<Utf16String> const& video_content_type, Optional<Utf16String> const& audio_content_type, MediaDecodingType decoding_type)
{
    // FIXME: 3. If configuration.keySystemConfiguration exists:
    if (false) {
        // 1. Set keySystemAccess to the result of running the Check Encrypted Decoding Support algorithm with
        //    configuration.
        // 2. If keySystemAccess is null, set supported to false, smooth to false, powerEfficient to false, and return
        //    info.
        // 3. Otherwise, set supported to true and continue with step 6.
    }
    // Otherwise, run the following steps:
    else {
        // NB: An absent content type places no constraint, which the all-true capabilities stand for below.
        auto unconstrained = [] { return DecoderCapabilitiesPromise::resolved(Optional<Media::DecoderCapabilities> { Media::DecoderCapabilities { .smooth = true, .power_efficient = true } }); };

        // 2. Let videoSupported be unknown.
        auto video_capabilities = unconstrained();

        // 3. If video is present in configuration, [...] set videoSupported to the result of running check MIME
        //   type support with videoMimeType, configuration's type, colorGamut, and transferFunction.
        if (video_content_type.has_value())
            video_capabilities = check_mime_type_support(*video_content_type, Media::TrackType::Video, decoding_type);

        // 4. Let audioSupported be unknown.
        auto audio_capabilities = unconstrained();

        // 5. If audio is present in configuration, [...] set audioSupported to the result of running check MIME type
        //    support with audioMimeType and configuration's type.
        if (audio_content_type.has_value())
            audio_capabilities = check_mime_type_support(*audio_content_type, Media::TrackType::Audio, decoding_type);

        // 6. If videoSupported or audioSupported is unsupported, set supported to false, smooth to false,
        //    powerEfficient to false, and return info.
        return combine_capability_answers(video_capabilities, audio_capabilities);
    }
}

bool web_media_capabilities_is_valid_mime_type(size_t content_type, bool is_video)
{
    auto string = Utf16String::from_raw(content_type);
    return is_video ? is_valid_video_mime_type(string) : is_valid_audio_mime_type(string);
}

void web_media_capabilities_request_decoding_capabilities(MediaCapabilities* media_capabilities, u64 request, size_t video_content_type, size_t audio_content_type, MediaDecodingType decoding_type)
{
    auto content_type_from_raw = [](size_t content_type) -> Optional<Utf16String> {
        if (content_type == 0)
            return {};
        return Utf16String::from_raw(content_type);
    };
    auto answer = [weak_media_capabilities = GC::Weak { *media_capabilities }, request](Optional<Media::DecoderCapabilities> const& capabilities) {
        auto media_capabilities = weak_media_capabilities.ptr();
        if (!media_capabilities)
            return;
        web_rust_media_capabilities_decoding_capabilities_answered(JS::HostABI::vm_to_abi(JS::VM::the()), media_capabilities.ptr(), request, capabilities.has_value(), capabilities.has_value() && capabilities->smooth, capabilities.has_value() && capabilities->power_efficient);
    };
    request_media_decoding_capabilities(content_type_from_raw(video_content_type), content_type_from_raw(audio_content_type), decoding_type)
        ->when_resolved([answer](Optional<Media::DecoderCapabilities>& capabilities) {
            answer(capabilities);
        })
        .when_rejected([answer](Error&) {
            answer({});
        });
}

}
