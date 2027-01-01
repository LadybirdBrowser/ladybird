/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <AK/Variant.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

namespace Web::WebRTC {

// Passes audio packets on, by way of a script transform if there is one, on whichever thread has the next packet. The
// main thread decides where packets go, and once it has changed that, no packet goes the old way.
class TransformedAudioSink : public AtomicRefCounted<TransformedAudioSink> {
public:
    WEB_API virtual ~TransformedAudioSink();

    struct Direct { };
    struct ToScriptTransform {
        NonnullRefPtr<HTML::DedicatedWorkerThreadLink> worker;
        u64 transform_id { 0 };
    };
    struct Nowhere { };
    using Route = Variant<Direct, ToScriptTransform, Nowhere>;
    void set_route(Route);
    // Takes the transform of an RTCRtpSender or an RTCRtpReceiver, which is no script transform if it is an SFrame one.
    void set_route_for_transform(bool has_transform, Optional<FrameTransform>);

    // Called on the thread of the worker whose transform wrote the frame.
    WEB_API void take_transformed_frame(u64 transform_id, EncodedFrame const&);

protected:
    explicit TransformedAudioSink(Route initial_route);

    // Called with the mutex held.
    virtual void deliver_transformed_frame(EncodedFrame const&) = 0;

    // Held while a packet is passed on, so that changes made on the main thread don't overtake it, and so that one
    // thread at a time passes packets on.
    Mutex m_mutex;
    Route m_route;
};

}
