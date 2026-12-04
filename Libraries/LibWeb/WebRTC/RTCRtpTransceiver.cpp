/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/MediaCapture/MediaStreamTrack.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebRTC/RTCPeerConnection.h>
#include <LibWeb/WebRTC/RTCRtpCapabilities.h>
#include <LibWeb/WebRTC/RTCRtpReceiver.h>
#include <LibWeb/WebRTC/RTCRtpSender.h>
#include <LibWeb/WebRTC/RTCRtpTransceiver.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCRtpTransceiver);

// Called by Bindings/Rust/src/web_rtc/rtc_track_event.rs.

GC::Ref<RTCRtpTransceiver> RTCRtpTransceiver::create(RTCPeerConnection& connection, GC::Ref<RTCRtpSender> sender, GC::Ref<RTCRtpReceiver> receiver, Bindings::RTCRtpTransceiverDirection direction, Bindings::MediaStreamTrackKind kind)
{
    return GC::Heap::the().allocate<RTCRtpTransceiver>(connection, sender, receiver, direction, kind);
}

RTCRtpTransceiver::RTCRtpTransceiver(RTCPeerConnection& connection, GC::Ref<RTCRtpSender> sender, GC::Ref<RTCRtpReceiver> receiver, Bindings::RTCRtpTransceiverDirection direction, Bindings::MediaStreamTrackKind kind)
    : m_connection(connection)
    , m_sender(sender)
    , m_receiver(receiver)
    , m_direction(direction)
    , m_kind(kind)
{
}

RTCRtpTransceiver::~RTCRtpTransceiver() = default;

void RTCRtpTransceiver::visit_edges(JS::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_connection);
    visitor.visit(m_sender);
    visitor.visit(m_receiver);
}

void RTCRtpTransceiver::set_direction(Bindings::RTCRtpTransceiverDirection direction)
{
    if (m_stopping || m_connection->is_closed() || direction == m_direction)
        return;
    m_direction = direction;
    if (auto* client = WebRTCAgent::the().existing_client())
        client->async_set_transceiver_direction(m_connection->pc_id(), m_sender->sender_id(), idl_enum_to_string(direction).to_utf8());
    m_connection->update_negotiation_needed_flag();
}

// https://www.w3.org/TR/webrtc/#dom-rtcrtptransceiver-stop
WebIDL::ExceptionOr<void> RTCRtpTransceiver::stop_method()
{
    // 1. Let transceiver be the RTCRtpTransceiver object on which the method is invoked.
    // 2. Let connection be the RTCPeerConnection object associated with transceiver.
    auto& connection = *m_connection;
    // 3. If connection.[[IsClosed]] is true, throw an InvalidStateError.
    if (connection.is_closed())
        return WebIDL::InvalidStateError::create("RTCPeerConnection is closed"_utf16);
    // 4. If transceiver.[[Stopping]] is true, abort these steps.
    if (m_stopping)
        return {};
    // 5. Stop sending and receiving with transceiver.
    stop_sending_and_receiving();
    // 6. Update the negotiation-needed flag for connection.
    connection.update_negotiation_needed_flag();
    return {};
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtptransceiver-setcodecpreferences
WebIDL::ExceptionOr<void> RTCRtpTransceiver::set_codec_preferences(Vector<Bindings::RTCRtpCodec> codecs)
{
    auto tell_backend = [&] {
        Vector<WebRTCClient::CodecPreference> preferences;
        preferences.ensure_capacity(m_preferred_codecs.size());
        for (auto const& codec : m_preferred_codecs) {
            preferences.unchecked_append({
                .mime_type = codec.mime_type.to_well_formed_utf8(),
                .clock_rate = codec.clock_rate,
                .channels = codec.channels,
                .sdp_fmtp_line = codec.sdp_fmtp_line.map([](auto const& line) { return line.to_well_formed_utf8(); }),
            });
        }
        if (auto* client = WebRTCAgent::the().existing_client())
            client->async_set_codec_preferences(m_connection->pc_id(), m_transceiver_id, move(preferences));
    };

    // 1. Let transceiver be the RTCRtpTransceiver object this method was invoked on.
    // 2. Let codecs be the first argument.
    // 3. If codecs is an empty list, set transceiver.[[PreferredCodecs]] to codecs and abort these steps.
    if (codecs.is_empty()) {
        m_preferred_codecs = move(codecs);
        tell_backend();
        return {};
    }
    // 4. Remove any duplicate values in codecs, ensuring that the first occurrence of each value remains in place.
    Vector<Bindings::RTCRtpCodec> unique_codecs;
    for (auto& codec : codecs) {
        if (!unique_codecs.contains([&](auto const& other) { return codec_dictionary_match(codec, other); }))
            unique_codecs.append(move(codec));
    }
    // 5. Let kind be the transceiver's transceiver kind.
    auto kind = m_kind == Bindings::MediaStreamTrackKind::Audio ? "audio"_utf16 : "video"_utf16;
    // 6. Let codecCapabilities be the union of RTCRtpSender.getCapabilities(kind).codecs and
    //    RTCRtpReceiver.getCapabilities(kind).codecs.
    Vector<Bindings::RTCRtpCodec> codec_capabilities;
    if (auto capabilities = capabilities_for_sending(kind.utf16_view()); capabilities.has_value())
        codec_capabilities.extend(move(capabilities->codecs));
    if (auto capabilities = capabilities_for_receiving(kind.utf16_view()); capabilities.has_value())
        codec_capabilities.extend(move(capabilities->codecs));
    // 7. For each codec in codecs,
    for (auto& codec : unique_codecs) {
        // 1. If codec does not match any codec in codecCapabilities, throw InvalidModificationError.
        auto match = codec_capabilities.find_if([&](auto const& capability) { return codec_dictionary_match(codec, capability); });
        if (match.is_end())
            return WebIDL::InvalidModificationError::create("Codec is not one that can be sent or received"_utf16);
        codec = *match;
    }
    // 8. If codecs only contains entries for RTX, RED, FEC or Comfort Noise or is an empty set, throw
    //    InvalidModificationError. This ensures that we always have something to offer, regardless of
    //    transceiver.direction.
    auto carries_media = [](Bindings::RTCRtpCodec const& codec) {
        auto mime_type = codec.mime_type.to_well_formed_utf8().to_ascii_lowercase();
        return !mime_type.ends_with_bytes("/rtx"sv) && !mime_type.ends_with_bytes("/red"sv)
            && !mime_type.ends_with_bytes("/ulpfec"sv) && !mime_type.ends_with_bytes("/flexfec-03"sv)
            && !mime_type.ends_with_bytes("/cn"sv);
    };
    if (!unique_codecs.contains(carries_media))
        return WebIDL::InvalidModificationError::create("Codec preferences leave nothing to send or receive media with"_utf16);
    // 9. Set transceiver.[[PreferredCodecs]] to codecs.
    m_preferred_codecs = move(unique_codecs);
    tell_backend();
    return {};
}

// https://www.w3.org/TR/webrtc/#stop-sending-and-receiving
void RTCRtpTransceiver::stop_sending_and_receiving(bool disappear)
{
    // 1. Let sender be transceiver.[[Sender]].
    // 2. Let receiver be transceiver.[[Receiver]].
    m_connection->stop_sender(*m_sender);
    if (auto* client = WebRTCAgent::the().existing_client())
        client->async_stop_transceiver(m_connection->pc_id(), m_sender->sender_id());
    // FIXME: 4. In parallel, stop receiving media with receiver.
    // 5. If disappear is false, execute the steps for receiver.[[ReceiverTrack]] to be ended. This fires an event.
    if (!disappear) {
        m_receiver->track()->end();
    }
    // 6. Set transceiver.[[Direction]] to "inactive".
    m_direction = Bindings::RTCRtpTransceiverDirection::Inactive;
    // 7. Set transceiver.[[Stopping]] to true.
    m_stopping = true;
}

// https://www.w3.org/TR/webrtc/#stop-the-rtcrtptransceiver
void RTCRtpTransceiver::stop(bool disappear)
{
    // 1. If transceiver.[[Stopping]] is false, stop sending and receiving with transceiver and disappear.
    if (!m_stopping)
        stop_sending_and_receiving(disappear);
    // 2. Set transceiver.[[Stopped]] to true.
    m_stopped = true;
    // 3. Set transceiver.[[Receptive]] to false.
    m_receptive = false;
    // 4. Set transceiver.[[CurrentDirection]] to null.
    m_current_direction = {};
}

// The steps of the members of RTCRtpTransceiver that the Rust bindings run in C++, see
// Bindings/Rust/src/web_rtc/rtc_rtp_transceiver.rs.
enum class RTCRtpTransceiverSteps : u8 {
    Mid,
    Sender,
    Receiver,
    Direction,
    CurrentDirection,
    SetDirection,
    Stop,
};

// NB: The Rust bindings pass a direction by its index in the enumeration, and get one back in the same way.
static_assert(to_underlying(Bindings::RTCRtpTransceiverDirection::Sendrecv) == 0);
static_assert(to_underlying(Bindings::RTCRtpTransceiverDirection::Stopped) == 4);

extern "C" {

WEB_API FlatPtr web_rtc_rtp_transceiver_steps(RTCRtpTransceiver&, RTCRtpTransceiverSteps, u8 direction);

// Returns the string of the mid, or 0 if it is null, the cell of the sender or the receiver, the direction, or the
// current direction plus 1, or 0 if it is null. stop() returns 1 if it threw, which it does only as the connection is
// closed.
FlatPtr web_rtc_rtp_transceiver_steps(RTCRtpTransceiver& transceiver, RTCRtpTransceiverSteps steps, u8 direction)
{
    switch (steps) {
    case RTCRtpTransceiverSteps::Mid:
        return transceiver.mid().has_value() ? Utf16String { *transceiver.mid() }.into_raw() : 0;
    case RTCRtpTransceiverSteps::Sender:
        return bit_cast<FlatPtr>(transceiver.sender().ptr());
    case RTCRtpTransceiverSteps::Receiver:
        return bit_cast<FlatPtr>(transceiver.receiver().ptr());
    case RTCRtpTransceiverSteps::Direction:
        return to_underlying(transceiver.direction());
    case RTCRtpTransceiverSteps::CurrentDirection:
        return transceiver.current_direction().has_value() ? to_underlying(*transceiver.current_direction()) + 1 : 0;
    case RTCRtpTransceiverSteps::SetDirection:
        transceiver.set_direction(static_cast<Bindings::RTCRtpTransceiverDirection>(direction));
        return 0;
    case RTCRtpTransceiverSteps::Stop:
        return transceiver.stop_method().is_error() ? 1 : 0;
    }
    VERIFY_NOT_REACHED();
}
}

}
