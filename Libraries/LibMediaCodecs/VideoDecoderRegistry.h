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

using VideoDecoderFactory = DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> (*)(CodecID, ReadonlyBytes);

struct VideoDecoderRegistration {
    DecoderCapabilitiesFunction capabilities;
    VideoDecoderFactory create;
};

// What a container says of a stream that decides how it has to be decoded, and that neither its codec nor its
// configuration can say.
struct VideoStreamTraits {
    bool has_alpha_coded_beside_pictures { false };
};

struct CreatedVideoDecoder {
    NonnullOwnPtr<VideoDecoder> decoder;
    VideoDecoderSelection selection;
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

// A set of decoders that another process hosts. Creating one asks that process to create a decoder of its set.
struct DelegatedVideoDecoderSet {
    DecoderCapabilitiesFunction capabilities;
    DecoderErrorOr<VideoDecoderInSet> (*create)(ParsedCodec const&, ReadonlyBytes codec_initialization_data, u32 decoder_index, DecoderSearch);
};

// Makes decoders out of those of the sets after it, starting at the set index given. It refuses what it need not
// wrap, and must index each decoder by wrapped_decoder_index().
struct WrappingVideoDecoderSet {
    DecoderErrorOr<VideoDecoderInSet> (*create)(ParsedCodec const&, ReadonlyBytes codec_initialization_data, VideoStreamTraits const&, u32 first_decoder_index, i32 first_wrapped_set_index);
};

using VideoDecoderSet = Variant<ReadonlySpan<VideoDecoderRegistration>, DelegatedVideoDecoderSet, WrappingVideoDecoderSet>;

// A selection fits in the index of a wrapping set's decoder, with the set in the bits above those of the decoder.
constexpr u32 wrapped_decoder_index(VideoDecoderSelection wrapped)
{
    return (static_cast<u32>(wrapped.set_index()) * MAXIMUM_DECODER_COUNT_IN_SET) + wrapped.decoder_index();
}

// Where a wrapping set starts looking for a decoder to wrap, given the first index of the wrapping set that it may use.
struct WrappedDecoderPosition {
    i32 set_index { 0 };
    u32 first_decoder_index { 0 };
};
constexpr WrappedDecoderPosition first_wrapped_decoder_position(u32 first_decoder_index, i32 first_wrapped_set_index)
{
    WrappedDecoderPosition position {
        .set_index = static_cast<i32>(first_decoder_index / MAXIMUM_DECODER_COUNT_IN_SET),
        .first_decoder_index = first_decoder_index % MAXIMUM_DECODER_COUNT_IN_SET,
    };
    if (position.set_index < first_wrapped_set_index)
        return { .set_index = first_wrapped_set_index, .first_decoder_index = 0 };
    return position;
}

// Each process installs the sets of video decoders it uses, in priority order, before it decodes anything.
MEDIACODECS_API void install_video_decoders(Vector<VideoDecoderSet>);

// For the decoders of a set that this process hosts, including on behalf of a process that delegates to it.
MEDIACODECS_API Optional<DecoderCapabilities> video_decoder_set_capabilities(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&);
MEDIACODECS_API DecoderErrorOr<VideoDecoderInSet> create_video_decoder_in_set(ReadonlySpan<VideoDecoderRegistration>, ParsedCodec const&, ReadonlyBytes codec_initialization_data, u32 decoder_index, DecoderSearch);

MEDIACODECS_API Optional<DecoderCapabilities> video_decoder_capabilities(ParsedCodec const&);

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
MEDIACODECS_API DecoderErrorOr<CreatedVideoDecoder> create_video_decoder(ParsedCodec const&, ReadonlyBytes codec_initialization_data, VideoDecoderSelection after = {}, VideoStreamTraits const& = {});
// Creates the first decoder that can decode the codec, from the given index of the given set onward.
MEDIACODECS_API DecoderErrorOr<CreatedVideoDecoder> create_video_decoder_starting_at(ParsedCodec const&, ReadonlyBytes codec_initialization_data, i32 set_index, u32 first_decoder_index, VideoStreamTraits const& = {});
// Creates the decoder that a selection names, which must not be a decoder of a wrapping set.
MEDIACODECS_API DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_video_decoder_at(ParsedCodec const&, ReadonlyBytes codec_initialization_data, VideoDecoderSelection);

}
