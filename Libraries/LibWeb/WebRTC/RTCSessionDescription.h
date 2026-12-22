/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWebCommon/Bindings/RTCSessionDescription.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-pc/#rtcsessiondescription-class
// RTCSessionDescription is implemented in Bindings/Rust/src/web_rtc/rtc_session_description.rs.
class RTCSessionDescription final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCSessionDescription, rtc_session_description)

public:
    [[nodiscard]] static GC::Ref<RTCSessionDescription> create(Bindings::RTCSdpType, Utf16String sdp);
};

}
