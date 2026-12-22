/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/ByteBuffer.h>
#include <AK/NonnullRefPtr.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>
#include <LibWebCommon/HTML/SerializationRecords.h>

namespace Web::HTML {

class DedicatedWorkerThreadLink : public AtomicRefCounted<DedicatedWorkerThreadLink> {
public:
    virtual ~DedicatedWorkerThreadLink() = default;

    virtual void terminate() = 0;

    virtual void rtc_transform_init(u64 transform_id, SerializedTransferRecord options_record) = 0;
    virtual void rtc_transform_teardown(u64 transform_id) = 0;
    // Called on any thread.
    virtual void rtc_transform_encoded_frame(u64 transform_id, WebRTC::EncodedFrame) = 0;
    // What the transform writes from here on goes to the sender on the worker's thread, rather than to the owner.
    virtual void rtc_transform_send_audio_through(u64 transform_id, NonnullRefPtr<WebRTC::OutgoingAudioSender>) = 0;

    // Called on the render clock's thread.
    virtual void display_ticked() = 0;
    virtual void display_tick_was_refused() = 0;
};

}
