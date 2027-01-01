/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/RefCounted.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

// What a transform does with the frames that its worker writes, which rtc_rtp_script_transform.rs owns.
struct FrameWrittenCallback : public RefCounted<FrameWrittenCallback> {
    explicit FrameWrittenCallback(Function<void(EncodedFrame)> function)
        : function(move(function))
    {
    }

    Function<void(EncodedFrame)> function;
};

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs.
u64 web_rust_rtc_rtp_script_transform_id(RTCRtpScriptTransform const*);
HTML::WorkerAgentParent* web_rust_rtc_rtp_script_transform_agent(RTCRtpScriptTransform const*);
bool web_rust_rtc_rtp_script_transform_note_callback_registered(RTCRtpScriptTransform*);
FrameWrittenCallback* web_rust_rtc_rtp_script_transform_on_frame_written(RTCRtpScriptTransform const*);
void web_rust_rtc_rtp_script_transform_set_on_frame_written(RTCRtpScriptTransform*, FrameWrittenCallback*);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs.
void web_rtc_rtp_script_transform_init(HTML::WorkerAgentParent*, u64 transform_id, HTML::SerializedTransferRecord* serialized_options);
void web_rtc_rtp_script_transform_teardown(HTML::WorkerAgentParent*, u64 transform_id);
void web_rtc_rtp_script_transform_release_frame_written_callback(FrameWrittenCallback*);
}

void RTCRtpScriptTransform::enqueue_encoded_frame(EncodedFrame frame)
{
    GC::Ptr agent = web_rust_rtc_rtp_script_transform_agent(this);
    if (!agent)
        return;
    auto transform_id = web_rust_rtc_rtp_script_transform_id(this);
    dbgln_if(WEBRTC_DEBUG, "RTCRtpScriptTransform::enqueue_encoded_frame id={} ssrc={} seq={} len={}", transform_id, frame.ssrc, frame.sequence_number, frame.payload.size());
    if (!web_rust_rtc_rtp_script_transform_note_callback_registered(this)) {
        agent->register_transform_frame_callback(transform_id, [self = GC::Weak { *this }](EncodedFrame frame) {
            if (!self)
                return;
            // NB: The callback may be replaced while it runs.
            RefPtr callback = web_rust_rtc_rtp_script_transform_on_frame_written(self.ptr().ptr());
            if (callback)
                callback->function(move(frame));
        });
    }
    agent->rtc_transform_encoded_frame(transform_id, move(frame));
}

u64 RTCRtpScriptTransform::transform_id() const
{
    return web_rust_rtc_rtp_script_transform_id(this);
}

RefPtr<HTML::DedicatedWorkerThreadLink> RTCRtpScriptTransform::worker_thread_link() const
{
    if (GC::Ptr agent = web_rust_rtc_rtp_script_transform_agent(this))
        return agent->dedicated_worker_thread_link();
    return {};
}

void RTCRtpScriptTransform::set_on_frame_written(Function<void(EncodedFrame)> callback)
{
    web_rust_rtc_rtp_script_transform_set_on_frame_written(this, &adopt_ref(*new FrameWrittenCallback(move(callback))).leak_ref());
}

bool RTCRtpScriptTransform::has_frame_written_callback() const
{
    return web_rust_rtc_rtp_script_transform_on_frame_written(this) != nullptr;
}

void web_rtc_rtp_script_transform_init(HTML::WorkerAgentParent* agent, u64 transform_id, HTML::SerializedTransferRecord* serialized_options)
{
    agent->rtc_transform_init(transform_id, move(*adopt_own(*serialized_options)));
}

void web_rtc_rtp_script_transform_teardown(HTML::WorkerAgentParent* agent, u64 transform_id)
{
    agent->rtc_transform_teardown(transform_id);
}

void web_rtc_rtp_script_transform_release_frame_written_callback(FrameWrittenCallback* callback)
{
    callback->unref();
}

}
