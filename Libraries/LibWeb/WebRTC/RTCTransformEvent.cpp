/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWeb/WebRTC/RTCTransformEvent.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_transform_event.rs.
DOM::Event* web_rust_rtc_transform_event_create(JSVM*, JS::Realm*, RTCRtpScriptTransformer*);

// Called by Bindings/Rust/src/web_rtc/rtc_transform_event.rs.
JS::Object* web_rtc_rtp_script_transformer_wrap(JS::Realm*, RTCRtpScriptTransformer*);
}

GC::Ref<DOM::Event> create_rtc_transform_event(JS::Realm& realm, RTCRtpScriptTransformer& transformer)
{
    return *web_rust_rtc_transform_event_create(JS::HostABI::vm_to_abi(realm.vm()), &realm, &transformer);
}

JS::Object* web_rtc_rtp_script_transformer_wrap(JS::Realm* realm, RTCRtpScriptTransformer* transformer)
{
    return Bindings::wrap(Bindings::host_defined_wrapper_world(*realm), *realm, GC::Ref { *transformer }).ptr();
}

}
