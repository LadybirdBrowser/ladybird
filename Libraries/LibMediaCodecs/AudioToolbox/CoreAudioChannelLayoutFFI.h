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

// Services/MediaServer/Rust/src/decoders/audio_toolbox/frameworks.rs declares the same function.

extern "C" {

struct AudioChannelLayout;

// Writes the channel map of a layout that is the given number of bytes long, unless that fails.
MEDIACODECS_API LadybirdMediaError ladybird_media_core_audio_channel_layout_to_channel_map(AudioChannelLayout const*, u32 channel_layout_size, Audio::ChannelMap*);
}
