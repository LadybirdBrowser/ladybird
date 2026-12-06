/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RTCDataChannel.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::WebRTC {

using Bindings::RTCDataChannelInit;

// https://w3c.github.io/webrtc-pc/#rtcdatachannel
// RTCDataChannel is implemented in Bindings/Rust/src/web_rtc/rtc_data_channel.rs.
class RTCDataChannel final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCDataChannel, rtc_data_channel)

public:
    // What the underlying data transport of a channel reported, as rtc_data_channel.rs numbers it.
    enum class TransportEvent : u8 {
        Open,
        Closing,
        Closed,
        Error,
        BufferedAmountLow,
    };

    [[nodiscard]] static GC::Ref<RTCDataChannel> create(HTML::EnvironmentSettingsObject&, u64 channel_id, Utf16String label, bool ordered, Optional<u16> max_packet_life_time, Optional<u16> max_retransmits, Utf16String protocol, bool negotiated, Optional<u16> id, Bindings::RTCDataChannelState);

    void set_ready_state(Bindings::RTCDataChannelState);
    void transport_event(TransportEvent);
    void message_received(ReadonlyBytes, bool is_text, GC::Ptr<FileAPI::Blob>);
    bool binary_type_is_blob() const;
};

}
