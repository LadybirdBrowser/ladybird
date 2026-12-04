/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>

namespace Media {

// Decoders for streams that carry alpha in a form that no single decoder decodes. Each is a decoder of a later set
// with a second one like it that decodes the alpha.
MEDIACODECS_API WrappingVideoDecoderSet alpha_video_decoders();

}
