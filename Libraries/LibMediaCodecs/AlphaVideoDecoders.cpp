/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/AlphaVideoDecoders.h>
#include <LibMediaCodecs/SeparateAlphaVideoDecoder.h>

namespace Media {

// Pairs each decoder that can decode the stream with a second one like it for the alpha, until a pair can be made.
static DecoderErrorOr<VideoDecoderInSet> create_alpha_video_decoder(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, VideoStreamTraits const& traits, u32 first_decoder_index, i32 first_wrapped_set_index)
{
    if (!traits.has_alpha_coded_beside_pictures)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The stream carries no alpha that its decoders need help with"sv);

    auto position = first_wrapped_decoder_position(first_decoder_index, first_wrapped_set_index);
    while (true) {
        auto color = TRY(create_video_decoder_starting_at(codec, codec_initialization_data, position.set_index, position.first_decoder_index));
        auto selection = color.selection;
        auto alpha_decoder = create_video_decoder_at(codec, codec_initialization_data, selection);
        if (!alpha_decoder.is_error()) {
            auto decoder = make<SeparateAlphaVideoDecoder>(move(color.decoder), alpha_decoder.release_value());
            return VideoDecoderInSet { move(decoder), wrapped_decoder_index(selection) };
        }
        if (alpha_decoder.error().category() != DecoderErrorCategory::NotImplemented)
            return alpha_decoder.release_error();
        position = { .set_index = selection.set_index(), .first_decoder_index = selection.decoder_index() + 1 };
    }
}

WrappingVideoDecoderSet alpha_video_decoders()
{
    return { create_alpha_video_decoder };
}

}
