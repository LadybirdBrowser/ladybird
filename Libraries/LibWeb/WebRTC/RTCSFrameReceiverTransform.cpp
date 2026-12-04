/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/WebRTC/RTCSFrameReceiverTransform.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCSFrameReceiverTransform);

GC::Ref<RTCSFrameReceiverTransform> RTCSFrameReceiverTransform::create() { return GC::Heap::the().allocate<RTCSFrameReceiverTransform>(); }

RTCSFrameReceiverTransform::RTCSFrameReceiverTransform() = default;
RTCSFrameReceiverTransform::~RTCSFrameReceiverTransform() = default;

extern "C" {

// Called by the Rust bindings of RTCSFrameReceiverTransform, see Bindings/Rust/src/web_rtc/rtcs_frame_receiver_transform.rs.
WEB_API RTCSFrameReceiverTransform* web_rtc_sframe_receiver_transform_create_for_constructor();

RTCSFrameReceiverTransform* web_rtc_sframe_receiver_transform_create_for_constructor()
{
    return RTCSFrameReceiverTransform::create().ptr();
}
}

}
