/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>

namespace Media {

static Vector<ReadonlySpan<AudioDecoderRegistration>>& installed_audio_decoder_sets()
{
    static NeverDestroyed<Vector<ReadonlySpan<AudioDecoderRegistration>>> sets;
    return *sets;
}

void install_audio_decoders(Vector<ReadonlySpan<AudioDecoderRegistration>> sets)
{
    VERIFY(sets.size() <= MAXIMUM_DECODER_SET_COUNT);
    for (auto set : sets)
        VERIFY(set.size() <= MAXIMUM_DECODER_COUNT_IN_SET);
    installed_audio_decoder_sets() = move(sets);
}

Optional<DecoderCapabilities> audio_decoder_capabilities(ParsedCodec const& codec)
{
    for (auto set : installed_audio_decoder_sets()) {
        for (auto const& registration : set) {
            if (auto capabilities = registration.capabilities(codec); capabilities.has_value())
                return capabilities;
        }
    }
    return {};
}

DecoderErrorOr<CreatedAudioDecoder> create_audio_decoder(ParsedCodec const& codec, Audio::SampleSpecification const& sample_specification, ReadonlyBytes codec_initialization_data, AudioDecoderSelection after)
{
    if (track_type_from_codec_id(codec.codec_id()) != TrackType::Audio)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "{} is not an audio codec", codec.codec_id());

    auto const& sets = installed_audio_decoder_sets();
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
            auto decoder_or_error = registration.create(codec.codec_id(), sample_specification, codec_initialization_data);
            if (decoder_or_error.is_error() && decoder_or_error.error().category() == DecoderErrorCategory::NotImplemented)
                continue;
            return CreatedAudioDecoder { TRY(move(decoder_or_error)), AudioDecoderSelection { set_index, decoder_index } };
        }
    }
    return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not find an audio decoder for codec {}", codec.codec_id());
}

}
