/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoderBackend.h>

namespace Media::FFmpeg {

class FFmpegHardwareDecoderBackend;
struct FFmpegFunctions;

// The decoder as compiled against the headers of the FFmpeg that Ladybird is built with. A system FFmpeg has one only
// if it is of the same version.
HardwareVideoDecoderBackend const& vaapi_video_decoder_backend_for_bundled_ffmpeg();
HardwareVideoDecoderBackend const* vaapi_video_decoder_backend_for_system_ffmpeg(FFmpegFunctions const&);

// The decoder as compiled against the headers of another libavcodec major version, which is null unless the library is
// of that version. It is specialized for each major whose headers this build has.
template<unsigned LibAVCodecMajor>
HardwareVideoDecoderBackend const* vaapi_video_decoder_backend_for_library(void* library_handle);

// The same, for the decoder that runs over the hardware decoder shim.
FFmpegHardwareDecoderBackend const& vaapi_hardware_decoder_backend_for_bundled_ffmpeg();
FFmpegHardwareDecoderBackend const* vaapi_hardware_decoder_backend_for_system_ffmpeg(FFmpegFunctions const&);
template<unsigned LibAVCodecMajor>
FFmpegHardwareDecoderBackend const* vaapi_hardware_decoder_backend_for_library(void* library_handle);

}
