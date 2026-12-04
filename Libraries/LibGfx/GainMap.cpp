/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <LibGfx/BitmapSequence.h>
#include <LibGfx/GainMap.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <math.h>

namespace Gfx {

bool GainMapMetadata::is_valid() const
{
    auto is_valid_log2 = [](float value) {
        auto ratio = AK::exp2(value);
        return isfinite(ratio) && ratio > 0;
    };
    if (base_hdr_headroom < 0 || alternate_hdr_headroom < 0
        || !is_valid_log2(base_hdr_headroom) || !is_valid_log2(alternate_hdr_headroom)
        || AK::exp2(base_hdr_headroom) == AK::exp2(alternate_hdr_headroom))
        return false;
    for (size_t channel = 0; channel < 3; ++channel) {
        if (!is_valid_log2(gain_map_min[channel]) || !is_valid_log2(gain_map_max[channel])
            || gain_map_min[channel] > gain_map_max[channel]
            || !isfinite(gamma[channel]) || gamma[channel] <= 0 || !isfinite(1.f / gamma[channel])
            || !isfinite(base_offset[channel]) || !isfinite(alternate_offset[channel]))
            return false;
    }
    return true;
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::GainMapMetadata const& metadata)
{
    for (auto const* channels : { &metadata.gain_map_min, &metadata.gain_map_max, &metadata.gamma, &metadata.base_offset, &metadata.alternate_offset }) {
        for (auto channel : *channels)
            TRY(encoder.encode(channel));
    }
    TRY(encoder.encode(metadata.base_hdr_headroom));
    TRY(encoder.encode(metadata.alternate_hdr_headroom));
    return encoder.encode(metadata.use_base_color_space);
}

template<>
ErrorOr<Gfx::GainMapMetadata> decode(Decoder& decoder)
{
    auto read_channels = [&]() -> ErrorOr<Array<float, 3>> {
        Array<float, 3> channels;
        for (auto& channel : channels)
            channel = TRY(decoder.decode<float>());
        return channels;
    };
    Gfx::GainMapMetadata metadata {
        TRY(read_channels()),
        TRY(read_channels()),
        TRY(read_channels()),
        TRY(read_channels()),
        TRY(read_channels()),
        TRY(decoder.decode<float>()),
        TRY(decoder.decode<float>()),
        TRY(decoder.decode<bool>()),
    };
    if (!metadata.is_valid())
        return Error::from_string_literal("IPC: Invalid gain map metadata");
    return metadata;
}

template<>
ErrorOr<void> encode(Encoder& encoder, Gfx::GainMap const& gain_map)
{
    TRY(encoder.encode(gain_map.metadata));
    return encoder.encode(Gfx::BitmapSequence { { gain_map.image } });
}

template<>
ErrorOr<Gfx::GainMap> decode(Decoder& decoder)
{
    auto metadata = TRY(decoder.decode<Gfx::GainMapMetadata>());
    auto images = TRY(decoder.decode<Gfx::BitmapSequence>());
    if (images.bitmaps.size() != 1 || !images.bitmaps[0] || images.bitmaps[0]->format() != Gfx::BitmapFormat::BGRx8888)
        return Error::from_string_literal("IPC: Invalid gain map bitmap");
    return Gfx::GainMap { *images.bitmaps[0], metadata };
}

}
