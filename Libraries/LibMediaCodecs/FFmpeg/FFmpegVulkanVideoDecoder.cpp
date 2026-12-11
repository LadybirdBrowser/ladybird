/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoderBackend.h>
#include <LibMediaCodecs/SystemFFmpegHeaderMajors.h>

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
#    include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#endif

namespace Media::FFmpeg {

#define DECLARE_BACKEND_FOR_MAJOR(major) \
    template<>                           \
    FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend_for_library<major>(void* library_handle);
ENUMERATE_SYSTEM_FFMPEG_HEADER_MAJORS(DECLARE_BACKEND_FOR_MAJOR)
#undef DECLARE_BACKEND_FOR_MAJOR

static FFmpegHardwareDecoderBackend const* backend_for_system_ffmpeg()
{
#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    auto const* library = SystemFFmpeg::the();
    if (library == nullptr)
        return nullptr;
    if (auto const* backend = vulkan_hardware_decoder_backend_for_system_ffmpeg(library->functions()))
        return backend;
    switch (library->major()) {
        // The decoder reaches into FFmpeg's structs, so it is compiled against the headers of each libavcodec major
        // version that this build has, other than the one Ladybird is built with.
#    define BACKEND_FOR_MAJOR(major) \
    case major:                      \
        return vulkan_hardware_decoder_backend_for_library<major>(library->library_handle());
        ENUMERATE_SYSTEM_FFMPEG_HEADER_MAJORS(BACKEND_FOR_MAJOR)
#    undef BACKEND_FOR_MAJOR
    default:
        return nullptr;
    }
#else
    return nullptr;
#endif
}

bool FFmpegVulkanVideoDecoder::has_vulkan_decoder_for_system_ffmpeg()
{
    return backend_for_system_ffmpeg() != nullptr;
}

FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend(LadybirdMediaFFmpegHardwareLibrary library)
{
    switch (library) {
    case LadybirdMediaFFmpegHardwareLibrary::Bundled:
        return &vulkan_hardware_decoder_backend_for_bundled_ffmpeg();
    case LadybirdMediaFFmpegHardwareLibrary::System:
        return backend_for_system_ffmpeg();
    }
    VERIFY_NOT_REACHED();
}

}
