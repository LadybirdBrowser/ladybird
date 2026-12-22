/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/RTCPeerConnection.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>
#include <LibWeb/WebRTC/RTCRtpTransceiver.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <LibWebRTCClient/Client.h>

namespace Web::WebRTC {

using Direction = Bindings::RTCRtpTransceiverDirection;

// NB: The Rust implementation names the directions by the same numbers.
static_assert(to_underlying(Direction::Sendrecv) == 0);
static_assert(to_underlying(Direction::Sendonly) == 1);
static_assert(to_underlying(Direction::Recvonly) == 2);
static_assert(to_underlying(Direction::Inactive) == 3);
static_assert(to_underlying(Direction::Stopped) == 4);

// A codec that rtc_rtp_transceiver.rs prefers, whose strings it lends.
struct CodecPreference {
    FlatPtr mime_type;
    u32 clock_rate;
    i32 channels;
    FlatPtr sdp_fmtp_line;
};

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_transceiver.rs.
RTCRtpTransceiver* web_rust_rtc_rtp_transceiver_create(RTCPeerConnection&, RTCRtpSender*, RTCRtpReceiver*, Direction, Bindings::MediaStreamTrackKind);
void web_rust_rtc_rtp_transceiver_set_mid(RTCRtpTransceiver*, FlatPtr mid);
RTCRtpSender* web_rust_rtc_rtp_transceiver_sender(RTCRtpTransceiver const*);
RTCRtpReceiver* web_rust_rtc_rtp_transceiver_receiver(RTCRtpTransceiver const*);
Direction web_rust_rtc_rtp_transceiver_direction(RTCRtpTransceiver const*);
void web_rust_rtc_rtp_transceiver_set_direction(RTCRtpTransceiver*, Direction);
Bindings::MediaStreamTrackKind web_rust_rtc_rtp_transceiver_kind(RTCRtpTransceiver const*);
i32 web_rust_rtc_rtp_transceiver_current_direction(RTCRtpTransceiver const*);
void web_rust_rtc_rtp_transceiver_set_current_direction(RTCRtpTransceiver*, i32 direction);
i32 web_rust_rtc_rtp_transceiver_fired_direction(RTCRtpTransceiver const*);
void web_rust_rtc_rtp_transceiver_set_fired_direction(RTCRtpTransceiver*, Direction);
bool web_rust_rtc_rtp_transceiver_is_stopping(RTCRtpTransceiver const*);
bool web_rust_rtc_rtp_transceiver_is_stopped(RTCRtpTransceiver const*);
void web_rust_rtc_rtp_transceiver_set_receptive(RTCRtpTransceiver*, bool);
u64 web_rust_rtc_rtp_transceiver_id(RTCRtpTransceiver const*);
void web_rust_rtc_rtp_transceiver_set_id(RTCRtpTransceiver*, u64 transceiver_id);
void web_rust_rtc_rtp_transceiver_stop(RTCRtpTransceiver*, bool disappear);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_transceiver.rs.
void web_rtc_rtp_transceiver_send_direction(u64 pc_id, u64 sender_id, Direction);
void web_rtc_rtp_transceiver_send_stop(u64 pc_id, u64 sender_id);
void web_rtc_rtp_transceiver_send_codec_preferences(u64 pc_id, u64 transceiver_id, ReadonlySpan<CodecPreference>);
}

String transceiver_direction_to_string(Direction direction)
{
    switch (direction) {
    case Direction::Sendrecv:
        return "sendrecv"_string;
    case Direction::Sendonly:
        return "sendonly"_string;
    case Direction::Recvonly:
        return "recvonly"_string;
    case Direction::Inactive:
        return "inactive"_string;
    case Direction::Stopped:
        return "stopped"_string;
    }
    VERIFY_NOT_REACHED();
}

static Optional<Direction> optional_direction_from_abi(i32 direction)
{
    if (direction < 0)
        return {};
    return static_cast<Direction>(direction);
}

GC::Ref<RTCRtpTransceiver> RTCRtpTransceiver::create(RTCPeerConnection& connection, GC::Ref<RTCRtpSender> sender, GC::Ref<RTCRtpReceiver> receiver, Direction direction, Bindings::MediaStreamTrackKind kind)
{
    return *web_rust_rtc_rtp_transceiver_create(connection, sender.ptr(), receiver.ptr(), direction, kind);
}

void RTCRtpTransceiver::set_mid(Optional<Utf16String> mid)
{
    web_rust_rtc_rtp_transceiver_set_mid(this, mid.has_value() ? mid.release_value().into_raw() : 0);
}

GC::Ref<RTCRtpSender> RTCRtpTransceiver::sender() const
{
    return *web_rust_rtc_rtp_transceiver_sender(this);
}

GC::Ref<RTCRtpReceiver> RTCRtpTransceiver::receiver() const
{
    return *web_rust_rtc_rtp_transceiver_receiver(this);
}

Direction RTCRtpTransceiver::direction() const
{
    return web_rust_rtc_rtp_transceiver_direction(this);
}

void RTCRtpTransceiver::set_direction(Direction direction)
{
    web_rust_rtc_rtp_transceiver_set_direction(this, direction);
}

Bindings::MediaStreamTrackKind RTCRtpTransceiver::kind() const
{
    return web_rust_rtc_rtp_transceiver_kind(this);
}

Optional<Direction> RTCRtpTransceiver::current_direction() const
{
    return optional_direction_from_abi(web_rust_rtc_rtp_transceiver_current_direction(this));
}

void RTCRtpTransceiver::set_current_direction(Optional<Direction> direction)
{
    web_rust_rtc_rtp_transceiver_set_current_direction(this, direction.has_value() ? static_cast<i32>(to_underlying(*direction)) : -1);
}

Optional<Direction> RTCRtpTransceiver::fired_direction() const
{
    return optional_direction_from_abi(web_rust_rtc_rtp_transceiver_fired_direction(this));
}

void RTCRtpTransceiver::set_fired_direction(Direction direction)
{
    web_rust_rtc_rtp_transceiver_set_fired_direction(this, direction);
}

bool RTCRtpTransceiver::is_stopping() const
{
    return web_rust_rtc_rtp_transceiver_is_stopping(this);
}

bool RTCRtpTransceiver::is_stopped() const
{
    return web_rust_rtc_rtp_transceiver_is_stopped(this);
}

void RTCRtpTransceiver::set_receptive(bool receptive)
{
    web_rust_rtc_rtp_transceiver_set_receptive(this, receptive);
}

u64 RTCRtpTransceiver::transceiver_id() const
{
    return web_rust_rtc_rtp_transceiver_id(this);
}

void RTCRtpTransceiver::set_transceiver_id(u64 transceiver_id)
{
    web_rust_rtc_rtp_transceiver_set_id(this, transceiver_id);
}

void RTCRtpTransceiver::stop(bool disappear)
{
    web_rust_rtc_rtp_transceiver_stop(this, disappear);
}

void web_rtc_rtp_transceiver_send_direction(u64 pc_id, u64 sender_id, Direction direction)
{
    if (auto* client = WebRTCAgent::the().existing_client())
        client->async_set_transceiver_direction(pc_id, sender_id, transceiver_direction_to_string(direction));
}

void web_rtc_rtp_transceiver_send_stop(u64 pc_id, u64 sender_id)
{
    if (auto* client = WebRTCAgent::the().existing_client())
        client->async_stop_transceiver(pc_id, sender_id);
}

void web_rtc_rtp_transceiver_send_codec_preferences(u64 pc_id, u64 transceiver_id, ReadonlySpan<CodecPreference> codecs)
{
    Vector<WebRTCClient::CodecPreference> preferences;
    preferences.ensure_capacity(codecs.size());
    for (auto const& codec : codecs) {
        Optional<u16> channels;
        if (codec.channels >= 0)
            channels = static_cast<u16>(codec.channels);
        Optional<String> sdp_fmtp_line;
        if (codec.sdp_fmtp_line != 0)
            sdp_fmtp_line = Utf16String::from_raw(codec.sdp_fmtp_line).to_well_formed_utf8();
        preferences.unchecked_append({
            .mime_type = Utf16String::from_raw(codec.mime_type).to_well_formed_utf8(),
            .clock_rate = codec.clock_rate,
            .channels = channels,
            .sdp_fmtp_line = move(sdp_fmtp_line),
        });
    }
    if (auto* client = WebRTCAgent::the().existing_client())
        client->async_set_codec_preferences(pc_id, transceiver_id, move(preferences));
}

}
