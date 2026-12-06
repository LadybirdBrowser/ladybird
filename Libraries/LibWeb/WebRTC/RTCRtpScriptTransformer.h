/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Function.h>
#include <LibJS/Runtime/Value.h>
#include <LibWeb/Bindings/RTCRtpScriptTransformer.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransformer
// RTCRtpScriptTransformer is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
class WEB_API RTCRtpScriptTransformer final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpScriptTransformer, rtc_rtp_script_transformer)

public:
    // The "writeEncodedData" algorithm. Spec: the writable's write algorithm runs
    // writeEncodedData(transformer, frame) which "hands the frame to the next stage
    // of the pipeline" — i.e. to [[frameSource]] (the encoder/depacketizer) for
    // continued processing. The callback lets the worker route the frame back to the parent.
    using WriteEncodedDataAlgorithm = GC::Function<void(JS::Value frame)>;

    // https://w3c.github.io/webrtc-encoded-transform/#create-an-rtcrtpscripttransformer
    static GC::Ref<RTCRtpScriptTransformer> create(HTML::EnvironmentSettingsObject&, JS::Value options);

    // Configure the action to run when the worker writes a transformed frame to
    // [[writable]]. This represents the [[frameSource]]'s "consume the transformed
    // frame" entry point. Per spec [[frameSource]] is set by the host before the
    // rtctransform event is fired; we set it via this API immediately after construction.
    void set_write_encoded_data_algorithm(GC::Ptr<WriteEncodedDataAlgorithm>);

    // Enqueue a frame from [[frameSource]] into [[readable]], returning whether the controller accepted it.
    bool enqueue_encoded_frame(JS::Value frame);
};

}
