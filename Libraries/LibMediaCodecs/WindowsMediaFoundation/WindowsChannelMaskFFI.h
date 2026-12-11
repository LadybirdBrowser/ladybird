/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibAudio/ChannelMap.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>

// Libraries/LibMediaCodecs/Rust/src/windows_media_foundation/windows_media_foundation_audio_decoder.rs declares the
// same function.

extern "C" {

// Writes the channel map of a WAVEFORMATEXTENSIBLE channel mask, unless that fails.
MEDIACODECS_API LadybirdMediaError ladybird_media_windows_channel_mask_to_channel_map(u32 channel_mask, Audio::ChannelMap*);
}
