/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
RTCRtpScriptTransformer* web_rust_rtc_rtp_script_transformer_create(HTML::EnvironmentSettingsObject&, JSValue options);
void web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(RTCRtpScriptTransformer*, RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*);
bool web_rust_rtc_rtp_script_transformer_enqueue_encoded_frame(RTCRtpScriptTransformer*, JSValue frame);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*, JSValue frame);
}

GC::Ref<RTCRtpScriptTransformer> RTCRtpScriptTransformer::create(HTML::EnvironmentSettingsObject& settings_object, JS::Value options)
{
    return *web_rust_rtc_rtp_script_transformer_create(settings_object, JS::HostABI::value_to_abi(options));
}

void RTCRtpScriptTransformer::set_write_encoded_data_algorithm(GC::Ptr<WriteEncodedDataAlgorithm> algorithm)
{
    web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(this, algorithm.ptr());
}

bool RTCRtpScriptTransformer::enqueue_encoded_frame(JS::Value frame)
{
    return web_rust_rtc_rtp_script_transformer_enqueue_encoded_frame(this, JS::HostABI::value_to_abi(frame));
}

void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm* algorithm, JSValue frame)
{
    algorithm->function()(JS::HostABI::value_from_abi(frame));
}

}
