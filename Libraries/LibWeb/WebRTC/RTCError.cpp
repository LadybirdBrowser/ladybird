/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/WebRTC/RTCError.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCError);

GC::Ref<RTCError> RTCError::create() { return GC::Heap::the().allocate<RTCError>(); }

RTCError::RTCError()
    : WebIDL::DOMException("OperationError"_utf16_fly_string, {})
{
}
RTCError::~RTCError() = default;

extern "C" {

// Called by the Rust bindings of RTCError, see Bindings/Rust/src/web_rtc/rtc_error.rs.
WEB_API RTCError* web_rtc_error_create_for_constructor();

RTCError* web_rtc_error_create_for_constructor()
{
    return RTCError::create().ptr();
}
}

}
