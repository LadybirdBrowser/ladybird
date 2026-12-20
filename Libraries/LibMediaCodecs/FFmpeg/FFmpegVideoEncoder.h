/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/FFmpeg/FFmpegForward.h>
#include <LibMediaCodecs/VideoFrame.h>

namespace Media::FFmpeg {

// Encodes each picture before the next arrives, using only earlier frames as references. Produces keyframes on request.
// Takes 8-bit 4:2:0 frames in shared memory.
class MEDIACODECS_API FFmpegVideoEncoder final {
    AK_ALLOC_WITH_KMALLOC;

public:
    struct Frame {
        ByteBuffer data;
        bool is_keyframe { false };
    };

    static DecoderErrorOr<NonnullOwnPtr<FFmpegVideoEncoder>> try_create(CodecID, u32 width, u32 height, int bitrate);
    FFmpegVideoEncoder(FFmpegFunctions const&, AVCodecContext*, AVPacket*, AVFrame*);
    ~FFmpegVideoEncoder();

    u32 width() const;
    u32 height() const;

    // Copies the picture into the encoder's own memory, so that the frame need not be held while it is encoded.
    DecoderErrorOr<void> load_picture(VideoFrame const&);
    DecoderErrorOr<void> load_picture(VideoFrameMetadata const&, ReadonlyBytes planes);
    // Timestamps must increase. Returns no frame when the encoder drops a picture to meet its bitrate.
    DecoderErrorOr<Optional<Frame>> encode_loaded_picture(AK::Duration timestamp, bool as_keyframe);

private:
    FFmpegFunctions const& m_functions;
    AVCodecContext* m_codec_context;
    AVPacket* m_packet;
    AVFrame* m_frame;
    bool m_has_loaded_picture { false };
};

}
