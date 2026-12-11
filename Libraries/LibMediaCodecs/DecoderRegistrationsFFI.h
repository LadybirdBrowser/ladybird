/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>

extern "C" {

// The decoders of a set, which live as long as the process.
struct LadybirdMediaVideoDecoderRegistrations {
    Media::VideoDecoderRegistration const* data;
    size_t size;
};

static_assert(sizeof(Media::VideoDecoderRegistration) == 16);

// Returns the set that the function it is named after returns.
MEDIACODECS_API LadybirdMediaVideoDecoderRegistrations ladybird_media_platform_software_video_decoders();
}
