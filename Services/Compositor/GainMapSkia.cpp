/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <Compositor/GainMapSkia.h>
#include <core/SkColorSpace.h>

namespace Gfx {

SkGainmapInfo to_skia_gain_map_info(GainMapMetadata const& metadata)
{
    auto linear_ratios = [](Array<float, 3> const& values) -> SkColor4f {
        return { AK::exp2(values[0]), AK::exp2(values[1]), AK::exp2(values[2]), 1.f };
    };
    auto offsets = [](Array<float, 3> const& values) -> SkColor4f {
        return { values[0], values[1], values[2], 1.f };
    };
    bool hdr_base = metadata.base_hdr_headroom > metadata.alternate_hdr_headroom;
    SkGainmapInfo info;
    info.fGainmapRatioMin = linear_ratios(metadata.gain_map_min);
    info.fGainmapRatioMax = linear_ratios(metadata.gain_map_max);
    info.fGainmapGamma = { 1.f / metadata.gamma[0], 1.f / metadata.gamma[1], 1.f / metadata.gamma[2], 1.f };
    info.fEpsilonSdr = offsets(hdr_base ? metadata.alternate_offset : metadata.base_offset);
    info.fEpsilonHdr = offsets(hdr_base ? metadata.base_offset : metadata.alternate_offset);
    info.fDisplayRatioSdr = AK::exp2(min(metadata.base_hdr_headroom, metadata.alternate_hdr_headroom));
    info.fDisplayRatioHdr = AK::exp2(max(metadata.base_hdr_headroom, metadata.alternate_hdr_headroom));
    info.fBaseImageType = hdr_base ? SkGainmapInfo::BaseImageType::kHDR : SkGainmapInfo::BaseImageType::kSDR;
    if (!metadata.use_base_color_space)
        info.fGainmapMathColorSpace = SkColorSpace::MakeSRGB();
    return info;
}

}
