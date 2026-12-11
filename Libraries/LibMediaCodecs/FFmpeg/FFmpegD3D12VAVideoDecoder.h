/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#ifdef AK_OS_WINDOWS

namespace Media::FFmpeg {

class FFmpegHardwareDecoderBackend;

// The part of the D3D12VA decoder that reaches into FFmpeg's structs, for the decoder that runs over the hardware
// decoder shim. It decodes VP9 and AV1 through the bundled FFmpeg, into textures that another process samples.
FFmpegHardwareDecoderBackend const& d3d12va_hardware_decoder_backend();

}

#endif
