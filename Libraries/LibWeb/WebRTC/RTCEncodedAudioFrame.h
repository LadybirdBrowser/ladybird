/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RTCEncodedAudioFrame.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-encoded-transform/#rtcencodedaudioframe
// RTCEncodedAudioFrame is implemented in Bindings/Rust/src/web_rtc/rtc_encoded_audio_frame.rs.
class WEB_API RTCEncodedAudioFrame final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCEncodedAudioFrame, rtc_encoded_audio_frame)

public:
    // The wrapper of a frame as it enters a script transform, and the frame as it leaves one.
    static GC::Ref<JS::Object> create_from_encoded_frame(JS::Realm&, EncodedFrame);
    ErrorOr<EncodedFrame> to_encoded_frame() const;
};

}
