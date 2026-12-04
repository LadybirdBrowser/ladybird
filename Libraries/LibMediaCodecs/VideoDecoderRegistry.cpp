/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

static Vector<VideoDecoderSet>& installed_video_decoder_sets()
{
    static NeverDestroyed<Vector<VideoDecoderSet>> sets;
    return *sets;
}

void install_video_decoders(Vector<VideoDecoderSet> sets)
{
    VERIFY(sets.size() <= MAXIMUM_DECODER_SET_COUNT);
    for (auto const& set : sets) {
        if (auto const* registrations = set.get_pointer<ReadonlySpan<VideoDecoderRegistration>>())
            VERIFY(registrations->size() <= MAXIMUM_DECODER_COUNT_IN_SET);
    }
    installed_video_decoder_sets() = move(sets);
}

Optional<DecoderCapabilities> video_decoder_set_capabilities(ReadonlySpan<VideoDecoderRegistration> set, ParsedCodec const& codec)
{
    for (auto const& registration : set) {
        if (auto capabilities = registration.capabilities(codec); capabilities.has_value())
            return capabilities;
    }
    return {};
}

DecoderErrorOr<VideoDecoderInSet> create_first_video_decoder_in_set(ReadonlySpan<VideoDecoderRegistration> set, ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, u32 first_decoder_index)
{
    for (auto decoder_index = first_decoder_index; decoder_index < set.size(); decoder_index++) {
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

Optional<DecoderCapabilities> video_decoder_capabilities(ParsedCodec const& codec)
{
    for (auto const& set : installed_video_decoder_sets()) {
        auto capabilities = set.visit(
            [&](ReadonlySpan<VideoDecoderRegistration> registrations) { return video_decoder_set_capabilities(registrations, codec); },
            [&](DelegatedVideoDecoderSet const& delegated) { return delegated.capabilities(codec); });
        if (capabilities.has_value())
            return capabilities;
    }
    return {};
}

DecoderErrorOr<CreatedVideoDecoder> create_video_decoder(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, VideoDecoderSelection after)
{
    if (track_type_from_codec_id(codec.codec_id()) != TrackType::Video)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "{} is not a video codec", codec.codec_id());

    auto const& sets = installed_video_decoder_sets();
    i32 set_index = 0;
    u32 first_decoder_index = 0;
    if (after.has_value()) {
        set_index = after.set_index();
        first_decoder_index = after.decoder_index() + 1;
    }
    for (; set_index < static_cast<i32>(sets.size()); set_index++, first_decoder_index = 0) {
        auto decoder_or_error = sets[set_index].visit(
            [&](ReadonlySpan<VideoDecoderRegistration> registrations) { return create_first_video_decoder_in_set(registrations, codec, codec_initialization_data, first_decoder_index); },
            [&](DelegatedVideoDecoderSet const& delegated) {
                return delegated.create(codec, codec_initialization_data, first_decoder_index);
            });
        if (decoder_or_error.is_error() && decoder_or_error.error().category() == DecoderErrorCategory::NotImplemented)
            continue;
        auto decoder = TRY(move(decoder_or_error));
        VERIFY(decoder.index < MAXIMUM_DECODER_COUNT_IN_SET);
        return CreatedVideoDecoder { move(decoder.decoder), VideoDecoderSelection { set_index, decoder.index } };
    }
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not find a video decoder for codec {}", codec.codec_id());
}

}
