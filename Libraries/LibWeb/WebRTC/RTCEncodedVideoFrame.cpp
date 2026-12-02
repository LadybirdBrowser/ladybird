/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/ArrayBuffer.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/WebRTC/RTCEncodedVideoFrame.h>

namespace Web::WebRTC {

// What a transform can't change about a frame, as Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs has it.
struct RTCEncodedVideoFrameVideo {
    u8 codec { 0 };
    bool is_key_frame { false };
    u64 frame_id { 0 };
    u64 sender_pipeline { 0 };
    u64 receiver_id { 0 };
};

// What a frame carries besides its data, as Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs has it.
struct RTCEncodedVideoFramePacket {
    u32 ssrc { 0 };
    u8 payload_type { 0 };
    u32 rtp_timestamp { 0 };
    RTCEncodedVideoFrameVideo video;
};

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs.
JSObject* web_rust_rtc_encoded_video_frame_create(JSVM*, JS::Realm*, JSObject* data, RTCEncodedVideoFramePacket const*, size_t mime_type);
JSObject* web_rust_rtc_encoded_video_frame_packet(RTCEncodedVideoFrame const*, RTCEncodedVideoFramePacket*);
}

static Utf16String mime_type_of(Media::CodecID codec)
{
    switch (codec) {
    case Media::CodecID::VP8:
        return "video/VP8"_utf16;
    case Media::CodecID::VP9:
        return "video/VP9"_utf16;
    case Media::CodecID::H264:
        return "video/H264"_utf16;
    default:
        VERIFY_NOT_REACHED();
    }
}

GC::Ref<JS::Object> RTCEncodedVideoFrame::create_from_encoded_frame(JS::Realm& realm, EncodedFrame encoded_frame)
{
    auto const& video = encoded_frame.video.value();
    auto mime_type = mime_type_of(video.codec);
    RTCEncodedVideoFramePacket packet {
        .ssrc = encoded_frame.ssrc,
        .payload_type = encoded_frame.payload_type,
        .rtp_timestamp = encoded_frame.rtp_timestamp,
        .video = {
            .codec = to_underlying(video.codec),
            .is_key_frame = video.is_key_frame,
            .frame_id = video.frame_id,
            .sender_pipeline = video.sender_pipeline,
            .receiver_id = video.receiver_id,
        },
    };
    auto data = JS::ArrayBuffer::create(realm, move(encoded_frame.payload));
    return *JS::HostABI::object_from_abi(web_rust_rtc_encoded_video_frame_create(JS::HostABI::vm_to_abi(realm.vm()), &realm, JS::HostABI::object_to_abi(data.ptr()), &packet, mime_type.raw_identity()));
}

ErrorOr<EncodedFrame> RTCEncodedVideoFrame::to_encoded_frame() const
{
    RTCEncodedVideoFramePacket packet;
    auto& data = as<JS::ArrayBuffer>(*JS::HostABI::object_from_abi(web_rust_rtc_encoded_video_frame_packet(this, &packet)));
    return EncodedFrame {
        .payload = TRY(data.copy_to_byte_buffer(0, data.byte_length())),
        .ssrc = packet.ssrc,
        .payload_type = packet.payload_type,
        .rtp_timestamp = packet.rtp_timestamp,
        .sequence_number = 0,
        .video = EncodedFrame::Video {
            .codec = static_cast<Media::CodecID>(packet.video.codec),
            .is_key_frame = packet.video.is_key_frame,
            .frame_id = packet.video.frame_id,
            .sender_pipeline = packet.video.sender_pipeline,
            .receiver_id = packet.video.receiver_id,
        },
    };
}

}
