/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_VAAPI

#    include <LibMediaCodecs/Export.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h>

namespace Media::FFmpeg {

class MEDIACODECS_API FFmpegVAAPIVideoDecoder {
public:
    // Whether this build has a decoder compiled for the version of the system FFmpeg that the process loaded. Each codec
    // still depends on the library and the driver.
    static bool has_vaapi_decoder_for_system_ffmpeg();
};

// The part of the decoder that runs over the hardware decoder shim and reaches into FFmpeg's structs, for the library.
// It is null unless this build decodes through VA-API with the library, and the process has loaded the library.
FFmpegHardwareDecoderBackend const* vaapi_hardware_decoder_backend(LadybirdMediaFFmpegHardwareLibrary);

}

#endif
