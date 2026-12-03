/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/WebRTC/RTCIceCandidate.h>

namespace Web::WebRTC {

// Declared in Bindings/Rust/src/web_rtc/rtc_ice_candidate.rs.
extern "C" RTCIceCandidate* web_rust_rtc_ice_candidate_create(JSVM*, FlatPtr candidate, FlatPtr sdp_mid, i32 sdp_m_line_index);

GC::Ref<RTCIceCandidate> RTCIceCandidate::create(Utf16String candidate, Optional<Utf16String> sdp_mid, Optional<u16> sdp_m_line_index)
{
    FlatPtr raw_sdp_mid = sdp_mid.has_value() ? move(*sdp_mid).into_raw() : 0;
    return *web_rust_rtc_ice_candidate_create(JS::HostABI::vm_to_abi(JS::VM::the()), move(candidate).into_raw(), raw_sdp_mid, sdp_m_line_index.has_value() ? *sdp_m_line_index : -1);
}

}
