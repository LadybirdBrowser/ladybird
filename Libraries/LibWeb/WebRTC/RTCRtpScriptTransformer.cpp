/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>
#include <LibWeb/WebRTC/RTCEncodedVideoFrame.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>

namespace Web::WebRTC {

// What script wrote to [[writable]], as Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs has it.
enum class WrittenFrameKind : u8 {
    None = 0,
    Audio = 1,
    Video = 2,
};

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
RTCRtpScriptTransformer* web_rust_rtc_rtp_script_transformer_create(HTML::EnvironmentSettingsObject&, HTML::SerializedTransferRecord* serialized_options);
void web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(RTCRtpScriptTransformer*, RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*);

// Defined in Bindings/Rust/src/web_rtc/rtc_transform_event.rs.
void web_rust_rtc_queue_a_transform_event(HTML::WorkerGlobalScope&, HTML::EnvironmentSettingsObject&, RTCRtpScriptTransformer&);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*, WrittenFrameKind, Bindings::RustInterfaceCell* frame);
}

GC::Ptr<RTCRtpScriptTransformer> RTCRtpScriptTransformer::create(HTML::EnvironmentSettingsObject& settings_object, HTML::SerializedTransferRecord& serialized_options)
{
    return web_rust_rtc_rtp_script_transformer_create(settings_object, &serialized_options);
}

void RTCRtpScriptTransformer::set_write_encoded_data_algorithm(GC::Ptr<WriteEncodedDataAlgorithm> algorithm)
{
    web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(this, algorithm.ptr());
}

void RTCRtpScriptTransformer::queue_a_transform_event(HTML::WorkerGlobalScope& global_scope)
{
    web_rust_rtc_queue_a_transform_event(global_scope, HTML::relevant_settings_object(global_scope), *this);
}

bool RTCRtpScriptTransformer::enqueue_encoded_frame(EncodedFrame const& frame)
{
    if (frame.video.has_value())
        return RTCEncodedVideoFrame::enqueue_encoded_frame(*this, frame);
    return RTCEncodedAudioFrame::enqueue_encoded_frame(*this, frame);
}

void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm* algorithm, WrittenFrameKind kind, Bindings::RustInterfaceCell* frame)
{
    switch (kind) {
    case WrittenFrameKind::Audio:
        algorithm->function()(static_cast<RTCEncodedAudioFrame&>(*frame).to_encoded_frame());
        return;
    case WrittenFrameKind::Video:
        algorithm->function()(static_cast<RTCEncodedVideoFrame&>(*frame).to_encoded_frame());
        return;
    case WrittenFrameKind::None:
        algorithm->function()(Error::from_string_literal("What was written is not an encoded frame"));
        return;
    }
    VERIFY_NOT_REACHED();
}

}
