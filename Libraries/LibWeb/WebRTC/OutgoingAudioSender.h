/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteBuffer.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Variant.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

namespace Web::WebRTC {

// Takes the encoded audio of the track that an RTCRtpSender sends to the WebRTC helper, by way of the RTCRtpSender's
// script transform if it has one, on whichever thread has the next packet. The main thread decides where packets go,
// and once it has changed that, no packet goes the old way.
class OutgoingAudioSender final : public AtomicRefCounted<OutgoingAudioSender> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<OutgoingAudioSender> create(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const>);
    WEB_API ~OutgoingAudioSender();

    struct ToHelper { };
    struct ToScriptTransform {
        NonnullRefPtr<HTML::DedicatedWorkerThreadLink> worker;
        u64 transform_id { 0 };
    };
    struct Nowhere { };
    using Route = Variant<Nowhere, ToHelper, ToScriptTransform>;
    void set_route(Route);
    void set_ssrc(u32);

    void send_packet(u64 first_sample_index, ByteBuffer);
    WEB_API void send_transformed_frame(u64 transform_id, EncodedFrame const&);

private:
    OutgoingAudioSender(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const>);

    void send_to_helper(EncodedFrame const&);

    u64 const m_sender_id { 0 };
    NonnullRefPtr<IPC::ThreadSafeMessagePoster> const m_helper;
    NonnullRefPtr<MediaCapture::AudioFrameFanout const> const m_fanout;

    // Held while a packet is handed on, so that changes made on the main thread don't overtake it.
    Mutex m_mutex;
    Route m_route { Nowhere {} };
    u32 m_ssrc { 0 };
    Optional<u64> m_timestamp_origin;
    u16 m_next_sequence_number { 0 };
    Optional<u32> m_last_sent_rtp_timestamp;
};

}
