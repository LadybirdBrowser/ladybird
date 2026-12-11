/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_VULKAN_DMABUF_IMAGES

#    include <LibMediaCodecs/Export.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h>

namespace Media::FFmpeg {

class MEDIACODECS_API FFmpegVulkanVideoDecoder {
public:
    // Whether this build has a decoder compiled for the version of the system FFmpeg that the process loaded. Each codec
    // still depends on the library and the GPU.
    static bool has_vulkan_decoder_for_system_ffmpeg();
};

// The part of the decoder that runs over the hardware decoder shim and reaches into FFmpeg's structs, for the library.
// It is null unless this build decodes through Vulkan with the library, and the process has loaded the library.
FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend(LadybirdMediaFFmpegHardwareLibrary);

}

#endif
