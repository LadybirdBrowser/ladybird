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

Optional<DecoderCapabilities> video_decoder_capabilities(ParsedCodec const& codec)
{
    for (auto const& set : installed_video_decoder_sets()) {
        auto capabilities = set.visit(
            [&](ReadonlySpan<VideoDecoderRegistration> registrations) { return video_decoder_set_capabilities(registrations, codec); },
            [&](DelegatedVideoDecoderSet const& delegated) { return delegated.capabilities(codec); },
            [](WrappingVideoDecoderSet const&) -> Optional<DecoderCapabilities> { return {}; });
        if (capabilities.has_value())
            return capabilities;
    }
    return {};
}

DecoderErrorOr<CreatedVideoDecoder> create_video_decoder(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, VideoDecoderSelection after, VideoStreamTraits const& traits)
{
    if (!after.has_value())
        return create_video_decoder_starting_at(codec, codec_initialization_data, 0, 0, traits);
    return create_video_decoder_starting_at(codec, codec_initialization_data, after.set_index(), after.decoder_index() + 1, traits);
}

DecoderErrorOr<CreatedVideoDecoder> create_video_decoder_starting_at(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, i32 set_index, u32 first_decoder_index, VideoStreamTraits const& traits)
{
    if (track_type_from_codec_id(codec.codec_id()) != TrackType::Video)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "{} is not a video codec", codec.codec_id());

    auto const& sets = installed_video_decoder_sets();
    VERIFY(set_index >= 0);
    for (; set_index < static_cast<i32>(sets.size()); set_index++, first_decoder_index = 0) {
        auto decoder_or_error = sets[set_index].visit(
            [&](ReadonlySpan<VideoDecoderRegistration> registrations) { return create_video_decoder_in_set(registrations, codec, codec_initialization_data, first_decoder_index, DecoderSearch::FromIndexOnward); },
            [&](DelegatedVideoDecoderSet const& delegated) {
                return delegated.create(codec, codec_initialization_data, first_decoder_index, DecoderSearch::FromIndexOnward);
            },
            [&](WrappingVideoDecoderSet const& wrapping) {
                return wrapping.create(codec, codec_initialization_data, traits, first_decoder_index, set_index + 1);
            });
        if (decoder_or_error.is_error() && decoder_or_error.error().category() == DecoderErrorCategory::NotImplemented)
            continue;
        auto decoder = TRY(move(decoder_or_error));
        // A wrapping set's index holds a whole selection.
        VERIFY(decoder.index < MAXIMUM_DECODER_COUNT_IN_SET || sets[set_index].has<WrappingVideoDecoderSet>());
        return CreatedVideoDecoder { move(decoder.decoder), VideoDecoderSelection { set_index, decoder.index } };
    }
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not find a video decoder for codec {}", codec.codec_id());
}

DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_video_decoder_at(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, VideoDecoderSelection selection)
{
    auto const& sets = installed_video_decoder_sets();
    VERIFY(selection.has_value());
    VERIFY(selection.set_index() < static_cast<i32>(sets.size()));
    auto decoder = TRY(sets[selection.set_index()].visit(
        [&](ReadonlySpan<VideoDecoderRegistration> registrations) { return create_video_decoder_in_set(registrations, codec, codec_initialization_data, selection.decoder_index(), DecoderSearch::OnlyAtIndex); },
        [&](DelegatedVideoDecoderSet const& delegated) {
            return delegated.create(codec, codec_initialization_data, selection.decoder_index(), DecoderSearch::OnlyAtIndex);
        },
        [&](WrappingVideoDecoderSet const&) -> DecoderErrorOr<VideoDecoderInSet> { VERIFY_NOT_REACHED(); }));
    VERIFY(decoder.index == selection.decoder_index());
    return move(decoder.decoder);
}

}
