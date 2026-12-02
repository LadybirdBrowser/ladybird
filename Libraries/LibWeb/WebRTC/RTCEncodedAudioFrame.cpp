/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>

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
JSObject* web_rust_rtc_encoded_audio_frame_create(JSVM*, JS::Realm*, JSObject* data, RTCEncodedAudioFramePacket const*);
JSObject* web_rust_rtc_encoded_audio_frame_packet(RTCEncodedAudioFrame const*, RTCEncodedAudioFramePacket*);
}

GC::Ref<JS::Object> RTCEncodedAudioFrame::create_from_encoded_frame(JS::Realm& realm, EncodedFrame encoded_frame)
{
    auto data = JS::ArrayBuffer::create(realm, move(encoded_frame.payload));
    RTCEncodedAudioFramePacket packet {
        .ssrc = encoded_frame.ssrc,
        .payload_type = encoded_frame.payload_type,
        .rtp_timestamp = encoded_frame.rtp_timestamp,
        .sequence_number = encoded_frame.sequence_number,
    };
    return *JS::HostABI::object_from_abi(web_rust_rtc_encoded_audio_frame_create(JS::HostABI::vm_to_abi(realm.vm()), &realm, JS::HostABI::object_to_abi(data.ptr()), &packet));
}

ErrorOr<EncodedFrame> RTCEncodedAudioFrame::to_encoded_frame() const
{
    RTCEncodedAudioFramePacket packet;
    auto& data = as<JS::ArrayBuffer>(*JS::HostABI::object_from_abi(web_rust_rtc_encoded_audio_frame_packet(this, &packet)));
    return EncodedFrame {
        .payload = TRY(data.copy_to_byte_buffer(0, data.byte_length())),
        .ssrc = packet.ssrc,
        .payload_type = packet.payload_type,
        .rtp_timestamp = packet.rtp_timestamp,
        .sequence_number = packet.sequence_number,
        .video = {},
    };
}

}
