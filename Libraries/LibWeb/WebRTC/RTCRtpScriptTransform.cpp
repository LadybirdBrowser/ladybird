/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Worker.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

GC_DEFINE_ALLOCATOR(RTCRtpScriptTransform);

extern "C" {

// Called by the Rust bindings of RTCRtpScriptTransform, see Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs,
// which hand over the record.
WEB_API RTCRtpScriptTransform* web_rtc_rtp_script_transform_create_for_constructor(HTML::Worker*, bool use_sframe, HTML::SerializedTransferRecord* serialized_options);

RTCRtpScriptTransform* web_rtc_rtp_script_transform_create_for_constructor(HTML::Worker* worker, bool use_sframe, HTML::SerializedTransferRecord* serialized_options)
{
    return RTCRtpScriptTransform::create_for_constructor(worker, use_sframe, move(*adopt_own(*serialized_options))).ptr();
}
}

// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpscripttransform-rtcrtpscripttransform
// NB: The Rust bindings run steps 1 to 4 and 7 of the constructor, and then these.
GC::Ref<RTCRtpScriptTransform> RTCRtpScriptTransform::create_for_constructor(GC::Ptr<HTML::Worker> worker, bool use_sframe, HTML::SerializedTransferRecord serialized_options)
{
    auto transform = GC::Heap::the().allocate<RTCRtpScriptTransform>();
    // 5. Initialize this's internal slot as follows: [[worker]] worker
    transform->m_worker = worker;
    // 6. Initialize this.[[useSFrame]] to useSFrame.
    transform->m_use_sframe = use_sframe;

    // 8. Queue a global task on the DOM manipulation task source with worker's WorkerGlobalScope to:
    //    8.1. Deserialize serializedOptions.
    //    8.2. Create an RTCRtpScriptTransformer with the deserialized options.
    //    8.3. Fire an event named rtctransform using RTCTransformEvent on the transformer's
    //         relevant global object.
    // The worker's thread gets serializedOptions verbatim in ConnectionFromClient::rtc_transform_init,
    // which runs steps 8.1–8.3 in the worker's realm.
    static u64 next_transform_id = 1;
    transform->m_transform_id = next_transform_id++;
    auto agent = transform->m_worker ? transform->m_worker->agent() : nullptr;
    if (agent)
        agent->rtc_transform_init(transform->m_transform_id, move(serialized_options));

    return transform;
}

RTCRtpScriptTransform::RTCRtpScriptTransform() = default;

RTCRtpScriptTransform::~RTCRtpScriptTransform() = default;

void RTCRtpScriptTransform::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_worker);
}

void RTCRtpScriptTransform::detach()
{
    if (m_detached)
        return;
    m_detached = true;
    m_on_frame_written = {};
    if (auto agent = m_worker ? m_worker->agent() : nullptr)
        agent->rtc_transform_teardown(m_transform_id);
}

void RTCRtpScriptTransform::enqueue_encoded_frame(EncodedFrame frame)
{
    auto agent = m_worker ? m_worker->agent() : nullptr;
    if (!agent || m_detached)
        return;
    dbgln_if(WEBRTC_DEBUG, "RTCRtpScriptTransform::enqueue_encoded_frame id={} ssrc={} seq={} len={}", m_transform_id, frame.ssrc, frame.sequence_number, frame.payload.size());
    if (!m_callback_registered) {
        agent->register_transform_frame_callback(m_transform_id, [self = GC::Weak { *this }](EncodedFrame frame) {
            if (!self || !self->m_on_frame_written)
                return;
            self->m_on_frame_written(move(frame));
        });
        m_callback_registered = true;
    }
    agent->rtc_transform_encoded_frame(m_transform_id, move(frame));
}

}
