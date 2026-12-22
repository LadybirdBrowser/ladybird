/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaClient/AudioDecoder.h>
#include <LibWeb/WebRTC/FrameSourceLog.h>
#include <LibWeb/WebRTC/ReceivedMediaTiming.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>

namespace Web::WebRTC {

// Decodes the audio that an RTCRtpReceiver receives and gives it to the receiver's track.
class IncomingAudioReceiver final : public TransformedAudioSink {
public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullRefPtr<IncomingAudioReceiver> create(RTCRtpReceiver const&);
    virtual ~IncomingAudioReceiver() override;

    // A receiver can be given another source to receive before the one it had is over. Packets of a source that was
    // not added, or was removed, go nowhere.
    void add_source(u64 source_id);
    void remove_source(u64 source_id);

    void receive_packet(u64 source_id, EncodedFrame, ReadonlySpan<u32> csrcs, Optional<u8> audio_level, ReadonlyBytes csrc_levels);

private:
    explicit IncomingAudioReceiver(RTCRtpReceiver const&);

    virtual void deliver_transformed_frame(EncodedFrame const&) override;

    struct Decoder {
        Media::CodecID codec { Media::CodecID::Unknown };
        NonnullOwnPtr<MediaClient::AudioDecoder> decoder;
        ReceivedMediaTiming timing;
    };
    struct Source {
        // Tells the audio that a transform hands back after the receiver was given another source from the new source's.
        u32 ssrc { 0 };
        Optional<Decoder> decoder;
    };
    void decode_and_give_to_track(Source&, EncodedFrame const&);

    NonnullRefPtr<MediaCapture::AudioFrameFanout> const m_track;
    FrameSourceLog m_source_log;
    HashMap<u64, Source> m_sources;
    Vector<float> m_interleaved_samples;
};

}
