/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/VAAPI/VAAPIDisplay.h>
#include <SystemProbe/VAAPIDescription.h>

static PlatformFeatures::DecodableBitDepths describe_codec(Media::VAAPIDisplay const& display, Media::CodecID codec_id)
{
    return {
        .decodes_8_bit = display.decodes(codec_id, 8),
        .decodes_10_bit = display.decodes(codec_id, 10),
    };
}

Optional<PlatformFeatures::VAAPIFacts> describe_vaapi(Gfx::DrmRenderNode render_node)
{
    auto display_or_error = Media::VAAPIDisplay::create(render_node);
    if (display_or_error.is_error()) {
        warnln("Could not open a VA-API display: {}", display_or_error.error());
        return {};
    }
    auto const& display = *display_or_error.value();

    return PlatformFeatures::VAAPIFacts {
        .vendor = display.vendor(),
        .h264 = describe_codec(display, Media::CodecID::H264),
        .h265 = describe_codec(display, Media::CodecID::H265),
        .vp9 = describe_codec(display, Media::CodecID::VP9),
        .av1 = describe_codec(display, Media::CodecID::AV1),
    };
}
