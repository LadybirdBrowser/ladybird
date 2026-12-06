/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Event.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>
#include <LibWeb/WebRTC/RTCTransformEvent.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_transform_event.rs.
DOM::Event* web_rust_rtc_transform_event_create(HTML::EnvironmentSettingsObject&, RTCRtpScriptTransformer*);
}

GC::Ref<DOM::Event> create_rtc_transform_event(HTML::EnvironmentSettingsObject& settings_object, RTCRtpScriptTransformer& transformer)
{
    return *web_rust_rtc_transform_event_create(settings_object, &transformer);
}

}
