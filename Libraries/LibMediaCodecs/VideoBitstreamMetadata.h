/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/Color.h>
#include <LibIPC/Forward.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/Export.h>

namespace Media {

// What a video frame's bitstream says alongside its picture, as the frames before it in decoding order leave it.
struct MEDIACODECS_API VideoBitstreamMetadata {
    // Its coding-independent code points are left unspecified.
    ColorMetadata high_dynamic_range_metadata;
    // What the frame's coded data said of how alpha relates to colour, if anything.
    Optional<Gfx::AlphaType> declared_alpha_type;
    // What holds for the frame if no frame that comes out before it has said anything.
    Gfx::AlphaType alpha_type_of_configuration { Gfx::AlphaType::Unpremultiplied };

    bool operator==(VideoBitstreamMetadata const&) const = default;
};

}

namespace IPC {

template<>
MEDIACODECS_API ErrorOr<void> encode(Encoder&, Media::VideoBitstreamMetadata const&);

template<>
MEDIACODECS_API ErrorOr<Media::VideoBitstreamMetadata> decode(Decoder&);

}
