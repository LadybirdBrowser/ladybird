/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/DecoderRegistrations.h>

namespace Media {

ReadonlySpan<VideoDecoderRegistration> platform_software_video_decoders()
{
    return {};
}

}
