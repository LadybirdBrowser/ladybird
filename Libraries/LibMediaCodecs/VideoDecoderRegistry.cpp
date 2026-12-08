/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

Optional<DecoderCapabilities> video_decoder_set_capabilities(ReadonlySpan<VideoDecoderRegistration> set, ParsedCodec const& codec)
{
    for (auto const& registration : set) {
        if (auto capabilities = registration.capabilities(codec); capabilities.has_value())
            return capabilities;
    }
    return {};
}

DecoderErrorOr<VideoDecoderInSet> create_video_decoder_in_set(ReadonlySpan<VideoDecoderRegistration> set, ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, u32 first_decoder_index, DecoderSearch search)
{
    size_t end_index = set.size();
    if (search == DecoderSearch::OnlyAtIndex)
        end_index = min(end_index, static_cast<size_t>(first_decoder_index) + 1);
    for (auto decoder_index = first_decoder_index; decoder_index < end_index; decoder_index++) {
        auto const& registration = set[decoder_index];
        if (!registration.capabilities(codec).has_value())
            continue;
        auto decoder_or_error = registration.create(codec.codec_id(), codec_initialization_data);
        if (decoder_or_error.is_error() && decoder_or_error.error().category() == DecoderErrorCategory::NotImplemented)
            continue;
        return VideoDecoderInSet { TRY(move(decoder_or_error)), decoder_index };
    }
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "No further decoder in the set can decode codec {}", codec.codec_id());
}

}
