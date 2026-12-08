/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoDecoder.h>

namespace Media {

using VideoDecoderFactory = DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> (*)(CodecID, ReadonlyBytes);

struct VideoDecoderRegistration {
    DecoderCapabilitiesFunction capabilities;
    VideoDecoderFactory create;
};

struct VideoDecoderInSet {
    NonnullOwnPtr<VideoDecoder> decoder;
    u32 index { 0 };
};

// Which decoders of a set may be created, given the index of one of them.
enum class DecoderSearch : u8 {
    // The first decoder at or after the index that can decode the codec.
    FromIndexOnward,
    // The decoder at the index, or none.
    OnlyAtIndex,
};

// For the decoders of a set that this process hosts, including on behalf of a process that delegates to it.
MEDIACODECS_API Optional<DecoderCapabilities> video_decoder_set_capabilities(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&);
MEDIACODECS_API DecoderErrorOr<VideoDecoderInSet> create_video_decoder_in_set(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&, ReadonlyBytes codec_initialization_data, u32 decoder_index, DecoderSearch);

}
