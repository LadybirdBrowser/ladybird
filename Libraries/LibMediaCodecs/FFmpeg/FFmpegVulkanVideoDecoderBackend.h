/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoderBackend.h>

#include <AK/Types.h>
#include <LibMediaCodecs/CodecID.h>

namespace Media::FFmpeg {

class FFmpegHardwareDecoderBackend;
struct FFmpegFunctions;

// The decoder as compiled against the headers of the FFmpeg that Ladybird is built with. A system FFmpeg has one only
// if it is of the same version.
HardwareVideoDecoderBackend const& vulkan_video_decoder_backend_for_bundled_ffmpeg();
HardwareVideoDecoderBackend const* vulkan_video_decoder_backend_for_system_ffmpeg(FFmpegFunctions const&);

// The decoder as compiled against the headers of another libavcodec major version, which is null unless the library is
// of that version. It is specialized for each major whose headers this build has.
template<unsigned LibAVCodecMajor>
HardwareVideoDecoderBackend const* vulkan_video_decoder_backend_for_library(void* library_handle);

// The same, for the decoder that runs over the hardware decoder shim.
FFmpegHardwareDecoderBackend const& vulkan_hardware_decoder_backend_for_bundled_ffmpeg();
FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend_for_system_ffmpeg(FFmpegFunctions const&);
template<unsigned LibAVCodecMajor>
FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend_for_library(void* library_handle);

// Whether the process's device decodes the codec's 4:2:0 profile, as the codec's bitstream numbers it, at the bit depth
// through a library of the libavcodec version. Unless asked not to, this also checks that the decoded images can be
// exported.
bool vulkan_video_device_decodes(CodecID, u8 profile, u8 bit_depth, u32 library_version, bool checks_exportable_format);

}
