/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/VideoBitstreamMetadata.h>

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Media::VideoBitstreamMetadata const& metadata)
{
    TRY(encoder.encode(metadata.high_dynamic_range_metadata.mastering_display_color_volume));
    TRY(encoder.encode(metadata.high_dynamic_range_metadata.content_light_level_information));
    TRY(encoder.encode(metadata.high_dynamic_range_metadata.maximum_scene_luminance));
    TRY(encoder.encode(metadata.declared_alpha_type));
    TRY(encoder.encode(metadata.alpha_type_of_configuration));
    return {};
}

template<>
ErrorOr<Media::VideoBitstreamMetadata> decode(Decoder& decoder)
{
    Media::VideoBitstreamMetadata metadata;
    metadata.high_dynamic_range_metadata.mastering_display_color_volume = TRY(decoder.decode<Optional<Media::MasteringDisplayColorVolume>>());
    metadata.high_dynamic_range_metadata.content_light_level_information = TRY(decoder.decode<Optional<Media::ContentLightLevelInformation>>());
    metadata.high_dynamic_range_metadata.maximum_scene_luminance = TRY(decoder.decode<Optional<float>>());
    if (auto luminance = metadata.high_dynamic_range_metadata.maximum_scene_luminance; luminance.has_value()) {
        if (!isfinite(*luminance))
            return Error::from_string_literal("IPC: Maximum scene luminance is not finite");
        if (*luminance <= 0)
            return Error::from_string_literal("IPC: Maximum scene luminance is not positive");
    }
    metadata.declared_alpha_type = TRY(decoder.decode<Optional<Gfx::AlphaType>>());
    if (metadata.declared_alpha_type.has_value() && !Gfx::is_valid_alpha_type(to_underlying(metadata.declared_alpha_type.value())))
        return Error::from_string_literal("IPC: Invalid declared alpha type");
    metadata.alpha_type_of_configuration = TRY(decoder.decode<Gfx::AlphaType>());
    if (!Gfx::is_valid_alpha_type(to_underlying(metadata.alpha_type_of_configuration)))
        return Error::from_string_literal("IPC: Invalid alpha type of the configuration");
    return metadata;
}

}
