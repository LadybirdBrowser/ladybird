/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>

namespace Web::WebRTC {

TransformedAudioSink::TransformedAudioSink(Route initial_route)
    : m_route(move(initial_route))
{
}

TransformedAudioSink::~TransformedAudioSink() = default;

void TransformedAudioSink::set_route(Route route)
{
    MutexLocker locker(m_mutex);
    m_route = move(route);
}

void TransformedAudioSink::set_route_for_transform(bool has_transform, GC::Ptr<RTCRtpScriptTransform> script_transform)
{
    if (!has_transform) {
        set_route(Direct {});
        return;
    }
    auto worker = script_transform ? script_transform->worker_thread_link() : nullptr;
    if (!worker) {
        // FIXME: An SFrame transform should encrypt or decrypt the packets, rather than keep them from going anywhere.
        set_route(Nowhere {});
        return;
    }
    // NB: The worker has to know where the transform's output goes before it is given the first packet.
    auto transform_id = script_transform->transform_id();
    worker->rtc_transform_give_audio_to(transform_id, *this);
    set_route(ToScriptTransform { .worker = worker.release_nonnull(), .transform_id = transform_id });
}

void TransformedAudioSink::take_transformed_frame(u64 transform_id, EncodedFrame const& frame)
{
    MutexLocker locker(m_mutex);
    auto const* transform = m_route.get_pointer<ToScriptTransform>();
    if (transform && transform->transform_id == transform_id)
        deliver_transformed_frame(frame);
}

}
