/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#if defined(USE_VULKAN_DMABUF_IMAGES) || defined(AK_OS_WINDOWS)

#    include <AK/Function.h>
#    include <AK/StringView.h>
#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/DecoderError.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#    include <LibMediaCodecs/VideoFramePool.h>
#    include <LibMediaCodecs/VideoSurface.h>

namespace FFMPEG_ABI_NAMESPACE {

// The FFmpeg decoder for the codec, if it can decode through the device type.
AVCodec const* hardware_capable_decoder(FFmpegFunctions const&, CodecID, AVHWDeviceType);
AVHWFramesContext& frames_context_of(AVFrame const&);
u8 bit_depth_of(AVHWFramesContext const&);
// Whether the library lays out the structs that hardware decoding uses as the headers this was compiled against do.
bool library_matches_these_headers(FFmpegFunctions const&);
// The decoders of an acceleration share one device context around the process's device for each FFmpeg, since a context
// only works with the FFmpeg that made it. The first decoder to ask describes the device, and the context lives as long
// as the process does.
DecoderErrorOr<AVBufferRef*> shared_device_context(FFmpegFunctions const&, AVHWDeviceType, StringView acceleration_name, Function<void(AVHWDeviceContext&)> const& describe_device);

}

#endif
