/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefPtr.h>
#include <AK/Variant.h>
#include <LibCore/Forward.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

namespace Web::WebRTC {

// For createEncodedStreams(), the window acts as the worker. The thread link delivers frames
// to the transformer on the window's event loop.
class EncodedStreams final : public HTML::DedicatedWorkerThreadLink {
public:
    // Becomes the transformer's [[frameSource]].
    static NonnullRefPtr<EncodedStreams> create(HTML::EnvironmentSettingsObject&, RTCRtpScriptTransformer&);
    virtual ~EncodedStreams() override;

    u64 transform_id() const { return m_transform_id; }

    // Called on the main thread.
    void set_on_frame_written(Function<void(EncodedFrame)>);
    bool has_frame_written_callback() const;
    // Stop frame delivery when the sender or receiver is destroyed.
    void detach();

    virtual void terminate() override { }
    virtual void rtc_transform_init(u64, HTML::SerializedTransferRecord) override { }
    virtual void rtc_transform_teardown(u64) override { }
    virtual void rtc_transform_encoded_frame(u64 transform_id, EncodedFrame) override;
    virtual void rtc_transform_give_audio_to(u64 transform_id, NonnullRefPtr<TransformedAudioSink>) override;
    virtual void display_ticked() override { }
    virtual void display_tick_was_refused() override { }

    // Called on the main thread when script writes a frame.
    void did_write_frame(EncodedFrame);

private:
    explicit EncodedStreams(u64 transform_id);

    void enqueue_on_main_thread(EncodedFrame const&);

    u64 const m_transform_id { 0 };
    NonnullRefPtr<Core::WeakEventLoopReference> m_owner_event_loop;

    Mutex m_mutex;
    RefPtr<TransformedAudioSink> m_audio_sink;
};

// Senders and receivers use their RTCRtpScriptTransform if present, otherwise their encoded streams.
class FrameTransform {
public:
    FrameTransform(GC::Ref<RTCRtpScriptTransform> transform)
        : m_transform(transform)
    {
    }
    FrameTransform(NonnullRefPtr<EncodedStreams> streams)
        : m_transform(move(streams))
    {
    }

    u64 transform_id() const;
    // Null once the worker is gone, or the transform was replaced.
    RefPtr<HTML::DedicatedWorkerThreadLink> worker_thread_link() const;
    void enqueue_encoded_frame(EncodedFrame);
    void set_on_frame_written(Function<void(EncodedFrame)>);
    bool has_frame_written_callback() const;

private:
    Variant<GC::Ref<RTCRtpScriptTransform>, NonnullRefPtr<EncodedStreams>> m_transform;
};

}

// The link posts tasks across threads but keeps window state on the main thread (see EncodedStreams.cpp).
GC_UNTRACED_CAPTURE_WITH_ROOTED_CALLBACKS(Web::WebRTC::EncodedStreams);
