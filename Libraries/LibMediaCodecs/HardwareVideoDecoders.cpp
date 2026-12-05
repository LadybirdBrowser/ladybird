/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibMediaCodecs/HardwareVideoDecoders.h>
#ifdef AK_OS_MACOS
#    include <LibMediaCodecs/VideoToolbox/VideoToolboxVideoDecoder.h>
#endif
#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#endif
#ifdef USE_VAAPI
#    include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoder.h>
#endif
#ifdef AK_OS_WINDOWS
#    include <LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.h>
#    include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundationVideoDecoder.h>
#endif

namespace Media {

#ifdef AK_OS_MACOS
static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_videotoolbox_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(VideoToolbox::VideoToolboxVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_vulkan_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(FFmpeg::FFmpegVulkanVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}
#endif

#ifdef USE_VAAPI
static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_vaapi_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(FFmpeg::FFmpegVAAPIVideoDecoder::try_create(codec_id, codec_initialization_data)) };
}
#endif

#ifdef AK_OS_WINDOWS
static Optional<DecoderCapabilities> windows_media_foundation_direct3d12_capabilities(ParsedCodec const& codec)
{
    return WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::capabilities(codec, WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::Mode::Direct3D12);
}

static DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> create_windows_media_foundation_direct3d12_video_decoder(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return NonnullOwnPtr<VideoDecoder> { TRY(WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::try_create(codec_id, codec_initialization_data, WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::Mode::Direct3D12)) };
}
#endif

ReadonlySpan<VideoDecoderRegistration> hardware_video_decoders()
{
#if defined(AK_OS_MACOS)
    static constexpr Array decoders {
        VideoDecoderRegistration { VideoToolbox::VideoToolboxVideoDecoder::capabilities, create_videotoolbox_video_decoder },
    };
    return decoders;
#elif defined(AK_OS_WINDOWS)
    // Media Foundation decodes H.264 and HEVC on the GPU, and FFmpeg decodes VP9 and AV1 there.
    static constexpr Array decoders {
        VideoDecoderRegistration { windows_media_foundation_direct3d12_capabilities, create_windows_media_foundation_direct3d12_video_decoder },
        VideoDecoderRegistration { FFmpeg::FFmpegD3D12VAVideoDecoder::capabilities, FFmpeg::FFmpegD3D12VAVideoDecoder::try_create },
    };
    return decoders;
#elif defined(USE_VULKAN_DMABUF_IMAGES)
    // Without a VA-API display or a Vulkan device in the process, each answers no capabilities and creates nothing.
    // VA-API is the more mature of the two, so it is tried first.
    static constexpr Array decoders {
#    ifdef USE_VAAPI
        VideoDecoderRegistration { FFmpeg::FFmpegVAAPIVideoDecoder::capabilities, create_vaapi_video_decoder },
#    endif
        VideoDecoderRegistration { FFmpeg::FFmpegVulkanVideoDecoder::capabilities, create_vulkan_video_decoder },
    };
    return decoders;
#else
    return {};
#endif
}

}
