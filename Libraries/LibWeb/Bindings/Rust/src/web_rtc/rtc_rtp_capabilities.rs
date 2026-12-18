/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What RTP media can be sent and received, and how codecs are matched against it.
//!
//! NB: What is listed here has to agree with what the backend offers, which is register_codecs() and build_api() in
//!     LibWebRTC's peer.rs.

use std::collections::HashMap;

use ak::Utf16String;
use libmedia_rust::codec_id::CodecID;
use libweb_rust::dom::strings::equals_ignoring_ascii_case;

use super::rtc_rtp_sender::{RTCRtpCapabilities, RTCRtpCodec, RTCRtpHeaderExtensionCapability};

unsafe extern "C" {
    /// Lends the codecs that there is a video encoder for.
    fn web_video_track_encoder_supported_codecs(codecs: &mut ak::Span<'static, CodecID>);
}

const VIDEO_CLOCK_RATE: u32 = 90_000;

fn codec(mime_type: &str, clock_rate: u32, channels: Option<u16>, sdp_fmtp_line: Option<&str>) -> RTCRtpCodec {
    RTCRtpCodec {
        channels,
        clock_rate,
        mime_type: Utf16String::from_utf8(mime_type),
        sdp_fmtp_line: sdp_fmtp_line.map(Utf16String::from_utf8),
    }
}

fn opus() -> RTCRtpCodec {
    codec("audio/opus", 48_000, Some(2), Some("minptime=10;useinbandfec=1"))
}

fn video_codecs(codec_id: CodecID) -> Vec<RTCRtpCodec> {
    match codec_id {
        CodecID::VP8 => vec![codec("video/VP8", VIDEO_CLOCK_RATE, None, None)],
        CodecID::VP9 => vec![codec("video/VP9", VIDEO_CLOCK_RATE, None, Some("profile-id=0"))],
        CodecID::H264 => [
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f",
            "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42001f",
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "level-asymmetry-allowed=1;packetization-mode=0;profile-level-id=42e01f",
            "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=640032",
        ]
        .into_iter()
        .map(|fmtp_line| codec("video/H264", VIDEO_CLOCK_RATE, None, Some(fmtp_line)))
        .collect(),
        _ => Vec::new(),
    }
}

/// RFC 4588 retransmission format, shared by all video codecs.
fn video_retransmission() -> RTCRtpCodec {
    codec("video/rtx", VIDEO_CLOCK_RATE, None, None)
}

fn header_extensions() -> Vec<RTCRtpHeaderExtensionCapability> {
    [
        "urn:ietf:params:rtp-hdrext:sdes:mid",
        "urn:ietf:params:rtp-hdrext:sdes:rtp-stream-id",
        "urn:ietf:params:rtp-hdrext:sdes:repaired-rtp-stream-id",
    ]
    .into_iter()
    .map(|uri| RTCRtpHeaderExtensionCapability {
        uri: Utf16String::from_utf8(uri),
    })
    .collect()
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-getcapabilities
pub(super) fn capabilities_for_sending(kind: &Utf16String) -> Option<RTCRtpCapabilities> {
    // The getCapabilities() method returns the most optimistic view of the capabilities of the system for sending
    // media of the given kind. If the system has no capabilities corresponding to the value of the kind argument,
    // getCapabilities returns null.
    // NB: What can be sent is what there is an encoder for, which is less than what can be received.
    let mut codecs = Vec::new();
    if *kind == "audio" {
        codecs.push(opus());
    } else if *kind == "video" {
        let mut supported_codecs = ak::Span::default();
        // SAFETY: LibWeb lends its list of codecs, which is static.
        unsafe { web_video_track_encoder_supported_codecs(&mut supported_codecs) };
        for &codec_id in supported_codecs.as_slice() {
            codecs.extend(video_codecs(codec_id));
        }
        if !codecs.is_empty() {
            codecs.push(video_retransmission());
        }
    } else {
        return None;
    }
    Some(RTCRtpCapabilities {
        codecs,
        header_extensions: header_extensions(),
    })
}

/// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcapabilities
pub(super) fn capabilities_for_receiving(kind: &Utf16String) -> Option<RTCRtpCapabilities> {
    // The getCapabilities() method returns the most optimistic view of the capabilities of the system for receiving
    // media of the given kind. If the system has no capabilities corresponding to the value of the kind argument,
    // getCapabilities returns null.
    let mut codecs = Vec::new();
    if *kind == "audio" {
        codecs.push(opus());
        codecs.push(codec("audio/PCMU", 8_000, None, None));
        codecs.push(codec("audio/PCMA", 8_000, None, None));
    } else if *kind == "video" {
        for codec_id in [CodecID::VP8, CodecID::VP9, CodecID::H264] {
            codecs.extend(video_codecs(codec_id));
        }
        codecs.push(video_retransmission());
    } else {
        return None;
    }
    Some(RTCRtpCapabilities {
        codecs,
        header_extensions: header_extensions(),
    })
}

/// The parameters of a line in key-value format ("a=1;b=2"), or None for any other line.
fn parse_key_value_fmtp_line(line: &Utf16String) -> Option<HashMap<String, String>> {
    let line = String::from_utf16_lossy(&line.to_utf16());
    let mut parameters = HashMap::new();
    for part in line.split(';').filter(|part| !part.is_empty()) {
        let part = part.trim_matches([' ', '\n', '\t', '\x0b', '\x0c', '\r']);
        let (key, value) = part.split_once('=')?;
        if key.is_empty() {
            return None;
        }
        parameters.insert(key.to_ascii_lowercase(), value.to_owned());
    }
    (!parameters.is_empty()).then_some(parameters)
}

/// https://w3c.github.io/webrtc-pc/#dfn-codec-dictionary-match
pub(super) fn codec_dictionary_match(first: &RTCRtpCodec, second: &RTCRtpCodec) -> bool {
    // 1. If first.mimeType is not an ASCII case-insensitive match for second.mimeType, return false.
    if !equals_ignoring_ascii_case(first.mime_type.as_units(), second.mime_type.as_units()) {
        return false;
    }

    // 2. If first.clockRate is different from second.clockRate, return false.
    if first.clock_rate != second.clock_rate {
        return false;
    }

    // 3. If either (but not both) of first.channels and second.channels are missing, or if they both exist and
    //    first.channels is different from second.channels, return false.
    if first.channels != second.channels {
        return false;
    }

    match (&first.sdp_fmtp_line, &second.sdp_fmtp_line) {
        (None, None) => {}

        // 4. If either (but not both) of first.sdpFmtpLine and second.sdpFmtpLine are missing, return false.
        (None, Some(_)) | (Some(_), None) => return false,

        // 5. If both first.sdpFmtpLine and second.sdpFmtpLine exist, run the following steps:
        (Some(first_line), Some(second_line)) => {
            // 1. If either of first.sdpFmtpLine and second.sdpFmtpLine is not in key-value format, return the result
            //    of performing an equals comparison between first.sdpFmtpLine and second.sdpFmtpLine.
            let (Some(first_media_format), Some(second_media_format)) = (
                parse_key_value_fmtp_line(first_line),
                parse_key_value_fmtp_line(second_line),
            ) else {
                return first_line == second_line;
            };

            // 2. Let firstMediaFormat be an ordered map of the media formats constructed from first.sdpFmtpLine and
            //    secondMediaFormat be an ordered map of the media formats constructed from second.sdpFmtpLine.
            // 3. If the media configurations described by firstMediaFormat and secondMediaFormat are not compatible,
            //    meaning they contain symmetrical parameters that are not equal, return false.
            // 4. If ignoreAsymmetricalParameters is false and any parameter is not equal between firstMediaFormat and
            //    secondMediaFormat, return false. This includes comparing the asymmetrical parameters.
            // No caller ignores asymmetrical parameters yet, so compare every parameter for steps 3 and 4.
            // FIXME: Also compare omitted parameters whose values can be inferred.
            if first_media_format.len() != second_media_format.len() {
                return false;
            }
            for (key, value) in &first_media_format {
                if !second_media_format
                    .get(key)
                    .is_some_and(|other| other.eq_ignore_ascii_case(value))
                {
                    return false;
                }
            }
        }
    }

    // 6. Return true.
    true
}
