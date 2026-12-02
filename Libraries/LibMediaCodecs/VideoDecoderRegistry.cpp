/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

static Vector<ReadonlySpan<VideoDecoderRegistration>>& installed_video_decoder_sets()
{
    static NeverDestroyed<Vector<ReadonlySpan<VideoDecoderRegistration>>> sets;
    return *sets;
}

void install_video_decoders(Vector<ReadonlySpan<VideoDecoderRegistration>> sets)
{
    installed_video_decoder_sets() = move(sets);
}

Optional<DecoderCapabilities> video_decoder_capabilities(ParsedCodec const& codec)
{
    for (auto set : installed_video_decoder_sets()) {
        for (auto const& registration : set) {
            if (auto capabilities = registration.capabilities(codec); capabilities.has_value())
                return capabilities;
        }
    }
    return {};
}

DecoderErrorOr<CreatedVideoDecoder> create_video_decoder(ParsedCodec const& codec, ReadonlyBytes codec_initialization_data, DecoderLatency latency, VideoDecoderSelection after)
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
        auto set = sets[set_index];
        for (auto decoder_index = first_decoder_index; decoder_index < set.size(); decoder_index++) {
            auto const& registration = set[decoder_index];
            if (!registration.capabilities(codec).has_value())
                continue;
            auto decoder_or_error = registration.create(codec.codec_id(), codec_initialization_data, latency);
            if (decoder_or_error.is_error() && decoder_or_error.error().category() == DecoderErrorCategory::NotImplemented)
                continue;
            return CreatedVideoDecoder { TRY(move(decoder_or_error)), VideoDecoderSelection { set_index, decoder_index } };
        }
    }
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not find a video decoder for codec {}", codec.codec_id());
}

}
