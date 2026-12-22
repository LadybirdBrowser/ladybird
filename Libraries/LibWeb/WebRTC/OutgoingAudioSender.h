/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <LibIPC/ThreadSafeMessagePoster.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>

namespace Web::WebRTC {

// Takes the encoded audio of the track that an RTCRtpSender sends to the WebRTC helper.
class OutgoingAudioSender final : public TransformedAudioSink {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<OutgoingAudioSender> create(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const>);
    virtual ~OutgoingAudioSender() override;

    void set_ssrc(u32);

    void send_packet(u64 first_sample_index, ByteBuffer);

private:
    OutgoingAudioSender(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const>);

    virtual void deliver_transformed_frame(EncodedFrame const& frame) override { send_to_helper(frame); }
    void send_to_helper(EncodedFrame const&);

    u64 const m_sender_id { 0 };
    NonnullRefPtr<IPC::ThreadSafeMessagePoster> const m_helper;
    NonnullRefPtr<MediaCapture::AudioFrameFanout const> const m_fanout;

    u32 m_ssrc { 0 };
    Optional<u64> m_timestamp_origin;
    u16 m_next_sequence_number { 0 };
    Optional<u32> m_last_sent_rtp_timestamp;
};

}
