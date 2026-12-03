/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RTCIceCandidate.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcicecandidate-interface
// RTCIceCandidate is implemented in Bindings/Rust/src/web_rtc/rtc_ice_candidate.rs.
class RTCIceCandidate final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCIceCandidate, rtc_ice_candidate)

public:
    [[nodiscard]] static GC::Ref<RTCIceCandidate> create(Utf16String candidate, Optional<Utf16String> sdp_mid, Optional<u16> sdp_m_line_index);
};

}
