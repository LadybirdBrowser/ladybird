/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Queue.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Codecs/RawYUV.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoFramePool.h>

namespace Media {

// Hands out raw YUV frames as they are, copied into frame buffers.
class MEDIACODECS_API RawYUVVideoDecoder final : public VideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    static Optional<DecoderCapabilities> capabilities(ParsedCodec const&);
    static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create(CodecID, ReadonlyBytes codec_initialization_data);

    virtual ~RawYUVVideoDecoder() override;

    virtual void set_storage_freed_callback(Function<void()>) override;
    virtual void set_decode_completed_callback(Function<void(DecodeCompletion)>) override { }
    virtual bool has_any_decode_in_progress() const override { return !m_pending_frames.is_empty(); }
    virtual DecoderErrorOr<void> receive_coded_data(CodedFrame const&, DecodeIntent) override;
    virtual void signal_end_of_stream() override { m_reached_end_of_stream = true; }
    virtual DecoderErrorOr<NonnullRefPtr<VideoFrame>> take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration> target = {}) override;
    virtual void flush() override;
    virtual String name() const override { return "Raw YUV"_string; }

private:
    RawYUVVideoDecoder(Codecs::RawYUVFormat, NonnullRefPtr<VideoFramePool>);

    struct PendingFrame {
        AK::Duration timestamp;
        AK::Duration duration;
        Codecs::RawYUVFormat format;
        FixedArray<u8> data;
    };

    Codecs::RawYUVFormat m_format;
    NonnullRefPtr<VideoFramePool> m_frame_pool;
    Queue<PendingFrame> m_pending_frames;
    bool m_reached_end_of_stream { false };
};

}
