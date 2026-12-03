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
RTCRtpScriptTransformer* web_rust_rtc_rtp_script_transformer_create(JSVM*, JS::Realm*, JSValue options);
void web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(JSVM*, RTCRtpScriptTransformer*, RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*);
bool web_rust_rtc_rtp_script_transformer_enqueue_encoded_frame(JSVM*, RTCRtpScriptTransformer*, JSValue frame);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_script_transformer.rs.
void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm*, JSValue frame);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<RTCRtpScriptTransformer> RTCRtpScriptTransformer::create(JS::Realm& realm, JS::Value options)
{
    return *web_rust_rtc_rtp_script_transformer_create(vm_abi(), &realm, JS::HostABI::value_to_abi(options));
}

void RTCRtpScriptTransformer::set_write_encoded_data_algorithm(GC::Ptr<WriteEncodedDataAlgorithm> algorithm)
{
    web_rust_rtc_rtp_script_transformer_set_write_encoded_data_algorithm(vm_abi(), this, algorithm.ptr());
}

bool RTCRtpScriptTransformer::enqueue_encoded_frame(JS::Value frame)
{
    return web_rust_rtc_rtp_script_transformer_enqueue_encoded_frame(vm_abi(), this, JS::HostABI::value_to_abi(frame));
}

void web_rtc_rtp_script_transformer_write_encoded_data(RTCRtpScriptTransformer::WriteEncodedDataAlgorithm* algorithm, JSValue frame)
{
    algorithm->function()(JS::HostABI::value_from_abi(frame));
}

}
