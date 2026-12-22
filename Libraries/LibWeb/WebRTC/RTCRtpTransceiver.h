/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/MediaStreamTrack.h>
#include <LibWebCommon/Bindings/RTCRtpTransceiver.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcrtptransceiver-interface
// RTCRtpTransceiver is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_transceiver.rs.
class RTCRtpTransceiver final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpTransceiver, rtc_rtp_transceiver)

public:
    [[nodiscard]] static GC::Ref<RTCRtpTransceiver> create(RTCPeerConnection&, GC::Ref<RTCRtpSender>, GC::Ref<RTCRtpReceiver>, Bindings::RTCRtpTransceiverDirection, Bindings::MediaStreamTrackKind);

    void set_mid(Optional<Utf16String>);
    GC::Ref<RTCRtpSender> sender() const;
    GC::Ref<RTCRtpReceiver> receiver() const;
    Bindings::RTCRtpTransceiverDirection direction() const;
    void set_direction(Bindings::RTCRtpTransceiverDirection);
    Bindings::MediaStreamTrackKind kind() const;
    Optional<Bindings::RTCRtpTransceiverDirection> current_direction() const;
    void set_current_direction(Optional<Bindings::RTCRtpTransceiverDirection>);
    Optional<Bindings::RTCRtpTransceiverDirection> fired_direction() const;
    void set_fired_direction(Bindings::RTCRtpTransceiverDirection);
    bool is_stopping() const;
    bool is_stopped() const;
    void set_receptive(bool);

    u64 transceiver_id() const;
    void set_transceiver_id(u64);

    void stop(bool disappear);
};

String transceiver_direction_to_string(Bindings::RTCRtpTransceiverDirection);

}
