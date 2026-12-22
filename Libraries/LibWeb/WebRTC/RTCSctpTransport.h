/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWebCommon/Bindings/RTCSctpTransport.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcsctptransport-interface
// RTCSctpTransport is implemented in Bindings/Rust/src/web_rtc/rtc_sctp_transport.rs.
class RTCSctpTransport final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCSctpTransport, rtc_sctp_transport)
};

}
