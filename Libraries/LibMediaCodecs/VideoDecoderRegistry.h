/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/DecoderCapabilities.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/DecoderSelection.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoDecoder.h>

namespace Media {

using VideoDecoderFactory = DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> (*)(CodecID, ReadonlyBytes, DecoderLatency);

struct VideoDecoderRegistration {
    DecoderCapabilitiesFunction capabilities;
    VideoDecoderFactory create;
};

struct CreatedVideoDecoder {
    NonnullOwnPtr<VideoDecoder> decoder;
    VideoDecoderSelection selection;
};

struct VideoDecoderInSet {
    NonnullOwnPtr<VideoDecoder> decoder;
    u32 index { 0 };
};

// A set of decoders that another process hosts. Creating one asks that process to create the first decoder of its set,
// starting at the given index, that can decode the codec.
struct DelegatedVideoDecoderSet {
    DecoderCapabilitiesFunction capabilities;
    DecoderErrorOr<VideoDecoderInSet> (*create)(ParsedCodec const&, ReadonlyBytes codec_initialization_data, DecoderLatency, u32 first_decoder_index);
};

using VideoDecoderSet = Variant<ReadonlySpan<VideoDecoderRegistration>, DelegatedVideoDecoderSet>;

// Each process installs the sets of video decoders it uses, in priority order, before it decodes anything.
MEDIACODECS_API void install_video_decoders(Vector<VideoDecoderSet>);

// For the decoders of a set that this process hosts, including on behalf of a process that delegates to it.
MEDIACODECS_API Optional<DecoderCapabilities> video_decoder_set_capabilities(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&);
MEDIACODECS_API DecoderErrorOr<VideoDecoderInSet> create_first_video_decoder_in_set(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&, ReadonlyBytes codec_initialization_data, DecoderLatency, u32 first_decoder_index);

MEDIACODECS_API Optional<DecoderCapabilities> video_decoder_capabilities(ParsedCodec const&);

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
MEDIACODECS_API DecoderErrorOr<CreatedVideoDecoder> create_video_decoder(ParsedCodec const&, ReadonlyBytes codec_initialization_data, DecoderLatency = DecoderLatency::Default, VideoDecoderSelection after = {});

}
