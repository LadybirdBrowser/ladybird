/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/WebRTC/RTCSFrameSenderTransform.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCSFrameSenderTransform);

GC::Ref<RTCSFrameSenderTransform> RTCSFrameSenderTransform::create() { return GC::Heap::the().allocate<RTCSFrameSenderTransform>(); }

RTCSFrameSenderTransform::RTCSFrameSenderTransform() = default;
RTCSFrameSenderTransform::~RTCSFrameSenderTransform() = default;

extern "C" {

// Called by the Rust bindings of RTCSFrameSenderTransform, see Bindings/Rust/src/web_rtc/rtcs_frame_sender_transform.rs.
WEB_API RTCSFrameSenderTransform* web_rtc_sframe_sender_transform_create_for_constructor();

RTCSFrameSenderTransform* web_rtc_sframe_sender_transform_create_for_constructor()
{
    return RTCSFrameSenderTransform::create().ptr();
}
}

}
