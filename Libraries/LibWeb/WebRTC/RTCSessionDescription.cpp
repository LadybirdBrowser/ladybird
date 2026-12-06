/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/RTCSessionDescription.h>

namespace Web::WebRTC {

// Declared in Bindings/Rust/src/web_rtc/rtc_session_description.rs.
extern "C" RTCSessionDescription* web_rust_rtc_session_description_create(Bindings::RTCSdpType, FlatPtr sdp);

GC::Ref<RTCSessionDescription> RTCSessionDescription::create(Bindings::RTCSdpType type, Utf16String sdp)
{
    return *web_rust_rtc_session_description_create(type, move(sdp).into_raw());
}

}
