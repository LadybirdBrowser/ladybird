/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
// RTCTransformEvent is implemented in Bindings/Rust/src/web_rtc/rtc_transform_event.rs.
WEB_API GC::Ref<DOM::Event> create_rtc_transform_event(JS::Realm&, RTCRtpScriptTransformer&);

}
