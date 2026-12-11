/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibMediaCodecs/HardwareVideoDecoders.h>
#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#endif

namespace Media {

#ifdef USE_VULKAN_DMABUF_IMAGES
static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_vulkan_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(FFmpeg::FFmpegVulkanVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}
#endif

ReadonlySpan<VideoDecoderRegistration> hardware_video_decoders()
{
#if defined(USE_VULKAN_DMABUF_IMAGES)
    static constexpr Array decoders {
        VideoDecoderRegistration { FFmpeg::FFmpegVulkanVideoDecoder::capabilities, create_vulkan_video_decoder },
    };
    return decoders;
#else
    return {};
#endif
}

}
