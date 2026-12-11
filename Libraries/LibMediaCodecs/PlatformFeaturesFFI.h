/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>
#include <LibPlatformFeatures/Feature.h>

// Libraries/LibMediaCodecs/Rust/src/platform_features.rs declares the same functions, and the values of the features.

extern "C" {

// Only for a process whose features are set up.
MEDIACODECS_API bool ladybird_media_process_feature_is_enabled(PlatformFeatures::Feature);

// Sets up the process's features once, as a VideoDecoderServer with nothing blocked would, for the unit tests of the
// decoders. The features are named as in their text form.
MEDIACODECS_API void ladybird_media_initialize_video_decoder_server_features_for_testing(LadybirdMediaBytes features);
}
