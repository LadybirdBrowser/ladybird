/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>

namespace Web::WebRTC {

// The fields of the RTP packet of a frame, as Bindings/Rust/src/web_rtc/rtc_encoded_audio_frame.rs has them.
struct RTCEncodedAudioFramePacket {
    u32 ssrc { 0 };
    u8 payload_type { 0 };
    u32 rtp_timestamp { 0 };
    u16 sequence_number { 0 };
};

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_encoded_audio_frame.rs.
bool web_rust_rtc_encoded_audio_frame_enqueue(RTCRtpScriptTransformer*, ReadonlyBytes payload, RTCEncodedAudioFramePacket const*);
void web_rust_rtc_encoded_audio_frame_packet(RTCEncodedAudioFrame const*, RTCEncodedAudioFramePacket*, ReadonlyBytes* data);
}

bool RTCEncodedAudioFrame::enqueue_encoded_frame(RTCRtpScriptTransformer& transformer, EncodedFrame const& encoded_frame)
{
    RTCEncodedAudioFramePacket packet {
        .ssrc = encoded_frame.ssrc,
        .payload_type = encoded_frame.payload_type,
        .rtp_timestamp = encoded_frame.rtp_timestamp,
        .sequence_number = encoded_frame.sequence_number,
    };
    return web_rust_rtc_encoded_audio_frame_enqueue(&transformer, encoded_frame.payload.bytes(), &packet);
}

ErrorOr<EncodedFrame> RTCEncodedAudioFrame::to_encoded_frame() const
{
    RTCEncodedAudioFramePacket packet {};
    ReadonlyBytes data;
    web_rust_rtc_encoded_audio_frame_packet(this, &packet, &data);
    return EncodedFrame {
        .payload = TRY(ByteBuffer::copy(data)),
        .ssrc = packet.ssrc,
        .payload_type = packet.payload_type,
        .rtp_timestamp = packet.rtp_timestamp,
        .sequence_number = packet.sequence_number,
        .video = {},
    };
}

}
