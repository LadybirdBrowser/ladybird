/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Function.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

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
    // NB: The algorithm gets an error if what was written is not an encoded frame, or its data could not be copied.
    using WriteEncodedDataAlgorithm = GC::Function<void(ErrorOr<EncodedFrame> frame)>;

    // https://w3c.github.io/webrtc-encoded-transform/#create-an-rtcrtpscripttransformer
    // NB: The options are the result of deserializing the serialized options in the realm of the settings object, and
    //     this returns null if that throws.
    static GC::Ptr<RTCRtpScriptTransformer> create(HTML::EnvironmentSettingsObject&, HTML::SerializedTransferRecord& serialized_options);

    // Configure the action to run when the worker writes a transformed frame to
    // [[writable]]. This represents the [[frameSource]]'s "consume the transformed
    // frame" entry point. Per spec [[frameSource]] is set by the host before the
    // rtctransform event is fired; we set it via this API immediately after construction.
    void set_write_encoded_data_algorithm(GC::Ptr<WriteEncodedDataAlgorithm>);

    // Queues a global task that fires an event named rtctransform at the global scope.
    void queue_a_transform_event(HTML::WorkerGlobalScope&);

    // Enqueue a new RTCEncodedAudioFrame or RTCEncodedVideoFrame of the encoded frame from [[frameSource]] into
    // [[readable]], returning whether the controller accepted it.
    bool enqueue_encoded_frame(EncodedFrame const&);
};

}
