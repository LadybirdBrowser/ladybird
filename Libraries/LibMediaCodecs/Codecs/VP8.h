/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibGfx/Size.h>
#include <LibMediaCodecs/Export.h>

namespace Media::Codecs {

class VP8 {
public:
    struct KeyframeHeader {
        u8 profile { 0 };
        // The size of the pictures that the keyframe starts.
        Gfx::IntSize size;

        bool operator==(KeyframeHeader const&) const = default;
    };

    // Nothing for a frame that isn't a keyframe.
    static MEDIACODECS_API Optional<KeyframeHeader> parse_keyframe_header(ReadonlyBytes coded_frame);
};

}
