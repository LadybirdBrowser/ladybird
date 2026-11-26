/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <LibMediaCodecs/Codecs/VideoBitstreamMetadataTracker.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/Forward.h>
#include <LibMediaCodecs/VideoDecoder.h>

namespace Media::FFmpeg {

// FFmpeg returns each packet's timestamp with the frame decoded from it, so a video decoder hands it a key instead and
// keeps the frame's timing, intent and HDR metadata under that key until the frame comes out.
class MEDIACODECS_API VideoFramesAwaitingOutput {
public:
    struct Frame {
        AK::Duration timestamp;
        AK::Duration duration;
        DecodeIntent intent;
        ColorMetadata high_dynamic_range_metadata;
        // What the frame's coded data said of how alpha relates to colour, if anything.
        Optional<Gfx::AlphaType> declared_alpha_type;
        // What the configuration says until the frame is taken, and from then on what holds for the frame. Frames
        // must be taken in the order they come out in.
        Gfx::AlphaType alpha_type { Gfx::AlphaType::Unpremultiplied };
    };

    VideoFramesAwaitingOutput(CodecID codec_id, ReadonlyBytes configuration)
        : m_bitstream_metadata_tracker(codec_id, configuration)
    {
    }

    DecoderErrorOr<u64> add(CodedFrame const&, DecodeIntent);
    Optional<Frame> take(i64 key);
    size_t size() const { return m_frames.size(); }
    void flush()
    {
        m_frames.clear();
        m_bitstream_metadata_tracker.forget_stream();
        m_alpha_type_in_output_order = {};
    }

private:
    Codecs::VideoBitstreamMetadataTracker m_bitstream_metadata_tracker;
    u64 m_next_key { 0 };
    HashMap<u64, Frame> m_frames;
    Optional<Gfx::AlphaType> m_alpha_type_in_output_order;
};

}
