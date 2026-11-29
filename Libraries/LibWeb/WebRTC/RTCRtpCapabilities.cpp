/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/String.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/WebRTC/RTCRtpCapabilities.h>

namespace Web::WebRTC {

// NB: What is listed here has to agree with what the backend offers, which is register_codecs() and build_api() in
//     LibWebRTC's peer.rs.

static RTCRtpCodec codec(Utf16String mime_type, u32 clock_rate, Optional<u16> channels = {}, Optional<Utf16String> sdp_fmtp_line = {})
{
    return { .channels = channels, .clock_rate = clock_rate, .mime_type = move(mime_type), .sdp_fmtp_line = move(sdp_fmtp_line) };
}

static RTCRtpCodec opus()
{
    return codec("audio/opus"_utf16, 48000, 2, "minptime=10;useinbandfec=1"_utf16);
}

static Vector<RTCRtpCodec> video_codecs(Media::CodecID codec_id)
{
    static constexpr u32 VIDEO_CLOCK_RATE = 90'000;
    Vector<RTCRtpCodec> codecs;
    switch (codec_id) {
    case Media::CodecID::VP8:
        codecs.append(codec("video/VP8"_utf16, VIDEO_CLOCK_RATE));
        break;
    case Media::CodecID::VP9:
        codecs.append(codec("video/VP9"_utf16, VIDEO_CLOCK_RATE, {}, "profile-id=0"_utf16));
        break;
    case Media::CodecID::H264:
        for (auto fmtp_line : {
                 "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"_utf16,
                 "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f"_utf16,
                 "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"_utf16,
                 "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f"_utf16,
                 "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640032"_utf16,
             })
            codecs.append(codec("video/H264"_utf16, VIDEO_CLOCK_RATE, {}, fmtp_line));
        break;
    default:
        break;
    }
    return codecs;
}

// RFC 4588 retransmission format, shared by all video codecs.
static RTCRtpCodec video_retransmission()
{
    return codec("video/rtx"_utf16, 90'000);
}

static Vector<RTCRtpHeaderExtensionCapability> header_extensions()
{
    return {
        { .uri = "urn:ietf:params:rtp-hdrext:sdes:mid"_utf16 },
        { .uri = "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id"_utf16 },
        { .uri = "urn:ietf:params:rtp-hdrext:sdes:repaired-rtp-stream-id"_utf16 },
    };
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-getcapabilities
Optional<RTCRtpCapabilities> capabilities_for_sending(Utf16View kind)
{
    // The getCapabilities() method returns the most optimistic view of the capabilities of the system for sending
    // media of the given kind. If the system has no capabilities corresponding to the value of the kind argument,
    // getCapabilities returns null.
    // NB: What can be sent is what there is an encoder for, which is less than what can be received.
    Vector<RTCRtpCodec> codecs;
    if (kind == "audio"sv) {
        codecs.append(opus());
    } else if (kind == "video"sv) {
        for (auto codec_id : MediaCapture::VideoTrackEncoder::supported_codecs())
            codecs.extend(video_codecs(codec_id));
        if (!codecs.is_empty())
            codecs.append(video_retransmission());
    } else {
        return {};
    }
    return RTCRtpCapabilities { .codecs = move(codecs), .header_extensions = header_extensions() };
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcapabilities
Optional<RTCRtpCapabilities> capabilities_for_receiving(Utf16View kind)
{
    // The getCapabilities() method returns the most optimistic view of the capabilities of the system for receiving
    // media of the given kind. If the system has no capabilities corresponding to the value of the kind argument,
    // getCapabilities returns null.
    Vector<RTCRtpCodec> codecs;
    if (kind == "audio"sv) {
        codecs.append(opus());
        codecs.append(codec("audio/PCMU"_utf16, 8000));
        codecs.append(codec("audio/PCMA"_utf16, 8000));
    } else if (kind == "video"sv) {
        for (auto codec_id : { Media::CodecID::VP8, Media::CodecID::VP9, Media::CodecID::H264 })
            codecs.extend(video_codecs(codec_id));
        codecs.append(video_retransmission());
    } else {
        return {};
    }
    return RTCRtpCapabilities { .codecs = move(codecs), .header_extensions = header_extensions() };
}

// Returns no value for lines outside key-value format ("a=1;b=2").
static Optional<HashMap<String, String>> parse_key_value_fmtp_line(Utf16String const& line)
{
    auto utf8_line = line.to_utf8();
    HashMap<String, String> parameters;
    for (auto part : utf8_line.bytes_as_string_view().split_view(';')) {
        part = part.trim_whitespace();
        auto separator = part.find('=');
        if (!separator.has_value() || *separator == 0)
            return {};
        auto key = part.substring_view(0, *separator).trim_whitespace();
        auto value = part.substring_view(*separator + 1).trim_whitespace();
        parameters.set(MUST(String::from_utf8(key)).to_ascii_lowercase(), MUST(String::from_utf8(value)));
    }
    if (parameters.is_empty())
        return {};
    return parameters;
}

// https://w3c.github.io/webrtc-pc/#dfn-codec-dictionary-match
bool codec_dictionary_match(RTCRtpCodec const& first, RTCRtpCodec const& second)
{
    // 1. If first.mimeType is not an ASCII case-insensitive match for second.mimeType, return false.
    if (!first.mime_type.equals_ignoring_ascii_case(second.mime_type))
        return false;
    // 2. If first.clockRate is different from second.clockRate, return false.
    if (first.clock_rate != second.clock_rate)
        return false;
    // 3. If either (but not both) of first.channels and second.channels are missing, or if they both exist and
    //    first.channels is different from second.channels, return false.
    if (first.channels != second.channels)
        return false;
    // 4. If either (but not both) of first.sdpFmtpLine and second.sdpFmtpLine are missing, return false.
    if (first.sdp_fmtp_line.has_value() != second.sdp_fmtp_line.has_value())
        return false;
    // 5. If both first.sdpFmtpLine and second.sdpFmtpLine exist, run the following steps:
    if (first.sdp_fmtp_line.has_value()) {
        // 1. If either of first.sdpFmtpLine and second.sdpFmtpLine is not in key-value format, return the result of
        //    performing an equals comparison between first.sdpFmtpLine and second.sdpFmtpLine.
        auto first_media_format = parse_key_value_fmtp_line(*first.sdp_fmtp_line);
        auto second_media_format = parse_key_value_fmtp_line(*second.sdp_fmtp_line);
        if (!first_media_format.has_value() || !second_media_format.has_value())
            return *first.sdp_fmtp_line == *second.sdp_fmtp_line;
        // 2. Let firstMediaFormat be an ordered map of the media formats constructed from first.sdpFmtpLine and
        //    secondMediaFormat be an ordered map of the media formats constructed from second.sdpFmtpLine.
        // 3. If the media configurations described by firstMediaFormat and secondMediaFormat are not compatible,
        //    meaning they contain symmetrical parameters that are not equal, return false.
        // 4. If ignoreAsymmetricalParameters is false and any parameter is not equal between firstMediaFormat and
        //    secondMediaFormat, return false. This includes comparing the asymmetrical parameters.
        // No caller ignores asymmetrical parameters yet, so compare every parameter for steps 3 and 4.
        // FIXME: Also compare omitted parameters whose values can be inferred.
        if (first_media_format->size() != second_media_format->size())
            return false;
        for (auto const& [key, value] : *first_media_format) {
            auto other = second_media_format->get(key);
            if (!other.has_value() || !other->equals_ignoring_ascii_case(value))
                return false;
        }
    }
    // 6. Return true.
    return true;
}

}
