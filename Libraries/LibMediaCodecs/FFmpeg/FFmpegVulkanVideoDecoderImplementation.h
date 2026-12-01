/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_VULKAN_DMABUF_IMAGES

#    include <LibMediaCodecs/CodecID.h>
#    include <LibMediaCodecs/CodecParameters.h>
#    include <LibMediaCodecs/DecoderCapabilities.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#    include <LibMediaCodecs/Vulkan/VulkanExportableImagePool.h>
#    include <LibMediaCodecs/Vulkan/VulkanVideoDevice.h>

namespace FFMPEG_ABI_NAMESPACE {

// Decodes through FFmpeg's Vulkan hardware acceleration into images that export as dma-bufs. Each finished frame is
// readied for another device to sample before it goes out.
class FFmpegVulkanVideoDecoderImplementation final : public FFmpegHardwareVideoDecoder {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Whether decoded images are exported themselves, rather than copied into images that export.
    enum class ExportsDirectly : u8 {
        No,
        Yes,
    };

    static Optional<DecoderCapabilities> capabilities(FFmpegFunctions const&, ParsedCodec const&);
    static DecoderErrorOr<NonnullOwnPtr<FFmpegVulkanVideoDecoderImplementation>> try_create(FFmpegFunctions const&, ExportsDirectly, CodecID, ReadonlyBytes codec_initialization_data);
    virtual ~FFmpegVulkanVideoDecoderImplementation() override;

private:
    // A decoder is created before its stream's format is known, and finds out whether its frames export once FFmpeg
    // negotiates it.
    enum class ChecksExportableFormat : u8 {
        No,
        Yes,
    };
    static Optional<DecoderCapabilities> capabilities(FFmpegFunctions const&, ParsedCodec const&, ChecksExportableFormat);

    FFmpegVulkanVideoDecoderImplementation(FFmpegFunctions const&, ExportsDirectly, VulkanVideoDevice&, CodecID, AVBufferRef* device_context, FixedArray<u8> codec_configuration);

    virtual void configure_codec_context(AVCodecContext&) override;
    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext&) override;
    virtual u64 completion_value_of(AVFrame const&) const override;
    virtual DecoderErrorOr<DecodedOutput> complete_frame(DecodingFrame&) override;

    DecoderErrorOr<void> prepare_to_copy_frames_from(AVFrame const&);
    DecoderErrorOr<NonnullRefPtr<VulkanExportableImagePool::Image>> copy_into_exportable_image(AVFrame const&);
    DecoderErrorOr<NonnullRefPtr<VideoSurface>> surface_for_frame(AVFrame const&);

    ExportsDirectly m_exports_directly;
    VulkanVideoDevice& m_device;
    Vector<u64> m_drm_format_modifiers;
    VkImageDrmFormatModifierListCreateInfoEXT m_drm_format_modifier_list {};

    // Only the completion thread uses these. Frames decoded into images that do not export are copied into ones that
    // do, which match the decoded images' format and size.
    RefPtr<VulkanExportableImagePool> m_exportable_images;
    VkCommandPool m_copy_command_pool { VK_NULL_HANDLE };
    VkCommandBuffer m_copy_command_buffer { VK_NULL_HANDLE };
};

}

#endif
