/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Diagnostics.h>
#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderSession.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoderBackend.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoderImplementation.h>
#include <LibMediaCodecs/GpuDeviceFailure.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <libdrm/drm_fourcc.h>
#include <string.h>

// A build against another FFmpeg release's headers has already included this inside its namespace.
extern "C" {
#include <libavutil/hwcontext_vulkan.h>
}

namespace FFMPEG_ABI_NAMESPACE {

namespace {

StringView decode_extension_for(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP9:
        return VK_KHR_VIDEO_DECODE_VP9_EXTENSION_NAME ""sv;
    case CodecID::AV1:
        return VK_KHR_VIDEO_DECODE_AV1_EXTENSION_NAME ""sv;
    case CodecID::H264:
        return VK_KHR_VIDEO_DECODE_H264_EXTENSION_NAME ""sv;
    case CodecID::H265:
        return VK_KHR_VIDEO_DECODE_H265_EXTENSION_NAME ""sv;
    default:
        VERIFY_NOT_REACHED();
    }
}

Optional<VkVideoComponentBitDepthFlagBitsKHR> component_bit_depth_for(u8 bit_depth)
{
    switch (bit_depth) {
    case 8:
        return VK_VIDEO_COMPONENT_BIT_DEPTH_8_BIT_KHR;
    case 10:
        return VK_VIDEO_COMPONENT_BIT_DEPTH_10_BIT_KHR;
    case 12:
        return VK_VIDEO_COMPONENT_BIT_DEPTH_12_BIT_KHR;
    default:
        return {};
    }
}

void lock_queue(AVHWDeviceContext*, u32 queue_family, u32)
{
    VulkanVideoDevice::the()->lock_queue(queue_family);
}

void unlock_queue(AVHWDeviceContext*, u32 queue_family, u32)
{
    VulkanVideoDevice::the()->unlock_queue(queue_family);
}

DecoderErrorOr<AVBufferRef*> device_context_for(FFmpegFunctions const& functions, VulkanVideoDevice& device)
{
    return shared_device_context(functions, AV_HWDEVICE_TYPE_VULKAN, "Vulkan"sv, [&](AVHWDeviceContext& device_context) {
        auto& vulkan_context = *static_cast<AVVulkanDeviceContext*>(device_context.hwctx);
        vulkan_context.get_proc_addr = vkGetInstanceProcAddr;
        vulkan_context.inst = device.instance();
        vulkan_context.phys_dev = device.physical_device();
        vulkan_context.act_dev = device.logical_device();
        vulkan_context.device_features = device.enabled_features();
        vulkan_context.enabled_dev_extensions = device.enabled_extensions().data();
        vulkan_context.nb_enabled_dev_extensions = static_cast<int>(device.enabled_extensions().size());
        // From libavutil 59.34.100, the device's queue families are listed. Before then, each purpose names its family.
        [&](auto& context) {
            if constexpr (requires { context.qf; }) {
                if (functions.avutil_version() >= AV_VERSION_INT(59, 34, 100)) {
                    for (auto const& family : device.queue_families()) {
                        auto& queue_family = context.qf[context.nb_qf++];
                        queue_family.idx = static_cast<int>(family.index);
                        queue_family.num = 1;
                        queue_family.flags = static_cast<VkQueueFlagBits>(family.flags);
                    }
                    return;
                }
            }
            // GCC also warns about the deprecated fields being named in the requirement.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wdeprecated-declarations"
            if constexpr (requires { context.queue_family_decode_index; }) {
                auto family_for = [&](VkQueueFlags purpose) {
                    for (auto const& family : device.queue_families()) {
                        if ((family.flags & purpose) != 0)
                            return static_cast<int>(family.index);
                    }
                    VERIFY_NOT_REACHED();
                };
                context.queue_family_comp_index = static_cast<int>(device.compute_queue_family());
                context.nb_comp_queues = 1;
                context.queue_family_tx_index = family_for(VK_QUEUE_TRANSFER_BIT);
                context.nb_tx_queues = 1;
                context.queue_family_decode_index = family_for(VK_QUEUE_VIDEO_DECODE_BIT_KHR);
                context.nb_decode_queues = 1;
            }
#pragma GCC diagnostic pop
        }(vulkan_context);
        // Each context would otherwise keep its own locks on queues that the others submit to as well.
        AK_IGNORE_DIAGNOSTIC("-Wdeprecated-declarations", vulkan_context.lock_queue = lock_queue;)
        AK_IGNORE_DIAGNOSTIC("-Wdeprecated-declarations", vulkan_context.unlock_queue = unlock_queue;)
    });
}

// Unbounded, like FFmpeg's own waits, so that a stalled device is recovered from by restarting the process. A failed
// wait, including one on a lost device, also ends the process, since freeing what the work may still use is unsafe.
void wait_for_semaphore(VkDevice device, VkSemaphore semaphore, u64 value)
{
    VkSemaphoreWaitInfo wait_info {};
    wait_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
    wait_info.semaphoreCount = 1;
    wait_info.pSemaphores = &semaphore;
    wait_info.pValues = &value;
    auto result = vkWaitSemaphores(device, &wait_info, NumericLimits<u64>::max());
    if (result != VK_SUCCESS)
        end_process_after_gpu_device_failure(ByteString::formatted("Waiting for Vulkan Video work failed with VkResult {}", to_underlying(result)));
}

// Reads the semaphore of the frame's image, and the value that its latest work signals, which FFmpeg updates on
// whichever thread submits work using the frame.
struct SemaphoreValue {
    VkSemaphore semaphore { VK_NULL_HANDLE };
    u64 value { 0 };
};

SemaphoreValue semaphore_value_of(AVFrame const& frame)
{
    auto& frames_context = frames_context_of(frame);
    auto& vulkan_frames_context = *static_cast<AVVulkanFramesContext*>(frames_context.hwctx);
    auto* vulkan_frame = reinterpret_cast<AVVkFrame*>(frame.data[0]);
    vulkan_frames_context.lock_frame(&frames_context, vulkan_frame);
    SemaphoreValue result { vulkan_frame->sem[0], vulkan_frame->sem_value[0] };
    vulkan_frames_context.unlock_frame(&frames_context, vulkan_frame);
    return result;
}

// FFmpeg 6.0 shares its major versions with 6.1, which changed the Vulkan structs to decode video.
bool library_decodes_vulkan_as_these_headers_describe(FFmpegFunctions const& functions)
{
    if (LIBAVUTIL_VERSION_MAJOR == 58 && functions.avutil_version() < AV_VERSION_INT(58, 29, 100))
        return false;
    return library_matches_these_headers(functions);
}

}

Optional<DecoderCapabilities> FFmpegVulkanVideoDecoderImplementation::capabilities(FFmpegFunctions const& functions, ParsedCodec const& codec)
{
    return capabilities(functions, codec, ChecksExportableFormat::Yes);
}

Optional<DecoderCapabilities> FFmpegVulkanVideoDecoderImplementation::capabilities(FFmpegFunctions const& functions, ParsedCodec const& codec, ChecksExportableFormat checks_exportable_format)
{
    auto* device = VulkanVideoDevice::the();
    if (device == nullptr)
        return {};

    auto codec_id = codec.codec_id();
    if (!device->has_enabled_extension(decode_extension_for(codec_id)))
        return {};
    if (hardware_capable_decoder(functions, codec_id, AV_HWDEVICE_TYPE_VULKAN) == nullptr)
        return {};
    // Before FFmpeg 7.1, decoding creates a sampler YCbCr conversion on the device.
    if (functions.avcodec_version() < AV_VERSION_INT(61, 13, 100) && !device->has_sampler_ycbcr_conversion())
        return {};

    VkVideoDecodeVP9ProfileInfoKHR vp9_profile {};
    vp9_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_VP9_PROFILE_INFO_KHR;
    VkVideoDecodeAV1ProfileInfoKHR av1_profile {};
    av1_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_AV1_PROFILE_INFO_KHR;
    VkVideoDecodeH264ProfileInfoKHR h264_profile {};
    h264_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H264_PROFILE_INFO_KHR;
    VkVideoDecodeH265ProfileInfoKHR h265_profile {};
    h265_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H265_PROFILE_INFO_KHR;
    VkVideoDecodeVP9CapabilitiesKHR vp9_capabilities {};
    vp9_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_VP9_CAPABILITIES_KHR;
    VkVideoDecodeAV1CapabilitiesKHR av1_capabilities {};
    av1_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_AV1_CAPABILITIES_KHR;
    VkVideoDecodeH264CapabilitiesKHR h264_capabilities {};
    h264_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H264_CAPABILITIES_KHR;
    VkVideoDecodeH265CapabilitiesKHR h265_capabilities {};
    h265_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H265_CAPABILITIES_KHR;

    VkVideoProfileInfoKHR profile_info {};
    profile_info.sType = VK_STRUCTURE_TYPE_VIDEO_PROFILE_INFO_KHR;
    profile_info.chromaSubsampling = VK_VIDEO_CHROMA_SUBSAMPLING_420_BIT_KHR;
    VkVideoDecodeCapabilitiesKHR decode_capabilities {};
    decode_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_CAPABILITIES_KHR;

    // Only 4:2:0 profiles decode to the formats that export.
    u8 bit_depth = 8;
    switch (codec_id) {
    case CodecID::VP9: {
        u8 profile = 0;
        if (auto parameters = codec.vp9_parameters(); parameters.has_value()) {
            profile = parameters->profile;
            bit_depth = max(parameters->bit_depth, static_cast<u8>(8));
        }
        if (profile != 0 && profile != 2)
            return {};
        vp9_profile.stdProfile = static_cast<StdVideoVP9Profile>(profile);
        profile_info.pNext = &vp9_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_VP9_BIT_KHR;
        decode_capabilities.pNext = &vp9_capabilities;
        break;
    }
    case CodecID::AV1: {
        u8 profile = 0;
        if (auto parameters = codec.av1_parameters(); parameters.has_value()) {
            profile = parameters->profile;
            bit_depth = max(parameters->bit_depth, static_cast<u8>(8));
        }
        if (profile != 0)
            return {};
        av1_profile.stdProfile = STD_VIDEO_AV1_PROFILE_MAIN;
        profile_info.pNext = &av1_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_AV1_BIT_KHR;
        decode_capabilities.pNext = &av1_capabilities;
        break;
    }
    case CodecID::H264: {
        // Without a profile, ask for High, which can decode the other two.
        h264_profile.stdProfileIdc = STD_VIDEO_H264_PROFILE_IDC_HIGH;
        if (auto parameters = codec.h264_parameters(); parameters.has_value()) {
            switch (parameters->profile().value_or(Codecs::H264::Profile::High10)) {
            case Codecs::H264::Profile::Baseline:
                h264_profile.stdProfileIdc = STD_VIDEO_H264_PROFILE_IDC_BASELINE;
                break;
            case Codecs::H264::Profile::Main:
                h264_profile.stdProfileIdc = STD_VIDEO_H264_PROFILE_IDC_MAIN;
                break;
            case Codecs::H264::Profile::High:
                break;
            default:
                return {};
            }
        }
        h264_profile.pictureLayout = VK_VIDEO_DECODE_H264_PICTURE_LAYOUT_PROGRESSIVE_KHR;
        profile_info.pNext = &h264_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_H264_BIT_KHR;
        decode_capabilities.pNext = &h264_capabilities;
        break;
    }
    case CodecID::H265: {
        h265_profile.stdProfileIdc = STD_VIDEO_H265_PROFILE_IDC_MAIN;
        if (auto parameters = codec.h265_parameters(); parameters.has_value()) {
            switch (parameters->profile().value_or(Codecs::H265::Profile::Main12)) {
            case Codecs::H265::Profile::Main:
                break;
            case Codecs::H265::Profile::Main10:
                h265_profile.stdProfileIdc = STD_VIDEO_H265_PROFILE_IDC_MAIN_10;
                bit_depth = 10;
                break;
            default:
                return {};
            }
        }
        profile_info.pNext = &h265_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_H265_BIT_KHR;
        decode_capabilities.pNext = &h265_capabilities;
        break;
    }
    default:
        VERIFY_NOT_REACHED();
    }

    // Only 8 and 10 bit samples decode into the formats that export.
    if (bit_depth != 8 && bit_depth != 10)
        return {};
    auto component_bit_depth = component_bit_depth_for(bit_depth);
    if (!component_bit_depth.has_value())
        return {};
    profile_info.lumaBitDepth = *component_bit_depth;
    profile_info.chromaBitDepth = *component_bit_depth;

    if (!device->decodes_codec_operation(profile_info.videoCodecOperation))
        return {};
    VkVideoCapabilitiesKHR video_capabilities {};
    video_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_CAPABILITIES_KHR;
    video_capabilities.pNext = &decode_capabilities;
    if (device->video_capabilities(profile_info, video_capabilities).is_error())
        return {};

    // Decoded frames are exported as dma-bufs, but a driver may not support any modifiers for export. Check whether
    // it does to determine whether export may succeed.
    auto output_format = bit_depth == 10 ? VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 : VK_FORMAT_G8_B8R8_2PLANE_420_UNORM;
    if (checks_exportable_format == ChecksExportableFormat::Yes && device->exportable_drm_format_modifiers(output_format, VulkanExportableImagePool::IMAGE_USAGE, 0, nullptr, {}).is_empty())
        return {};

    // Before FFmpeg 7.1, a device that decodes references into the output images, but cannot keep each reference in an
    // image of its own, has FFmpeg use an array of reference images that it never created.
    auto decodes_references_into_the_output = (decode_capabilities.flags & VK_VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_COINCIDE_BIT_KHR) != 0;
    auto keeps_references_in_separate_images = (video_capabilities.flags & VK_VIDEO_CAPABILITY_SEPARATE_REFERENCE_IMAGES_BIT_KHR) != 0;
    if (functions.avcodec_version() < AV_VERSION_INT(61, 19, 100) && decodes_references_into_the_output && !keeps_references_in_separate_images)
        return {};

    return DecoderCapabilities { .smooth = true, .power_efficient = true };
}

DecoderErrorOr<NonnullOwnPtr<FFmpegVulkanVideoDecoderImplementation>> FFmpegVulkanVideoDecoderImplementation::try_create(FFmpegFunctions const& functions, ExportsDirectly exports_directly, CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    auto* device = VulkanVideoDevice::the();
    if (device == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No Vulkan device can decode video in this process"sv);
    // The checks that depend on the stream's profile use the one its configuration names, if it has one.
    auto codec = parse_configuration_record(codec_id, codec_initialization_data).value_or(ParsedCodec { codec_id });
    if (!capabilities(functions, codec, ChecksExportableFormat::No).has_value())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "The Vulkan device cannot decode codec {} with this FFmpeg", codec_id);

    auto* device_context = TRY(device_context_for(functions, *device));
    auto codec_configuration = DECODER_TRY_ALLOC(FixedArray<u8>::create(codec_initialization_data));
    auto decoder = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegVulkanVideoDecoderImplementation(functions, exports_directly, *device, codec_id, device_context, move(codec_configuration))));
    TRY(decoder->initialize("VulkanDecode"sv));
    return decoder;
}

FFmpegVulkanVideoDecoderImplementation::FFmpegVulkanVideoDecoderImplementation(FFmpegFunctions const& functions, ExportsDirectly exports_directly, VulkanVideoDevice& device, CodecID codec_id, AVBufferRef* device_context, FixedArray<u8> codec_configuration)
    : FFmpegHardwareVideoDecoder(functions, "Vulkan"sv, AV_HWDEVICE_TYPE_VULKAN, AV_PIX_FMT_VULKAN, codec_id, device_context, move(codec_configuration))
    , m_exports_directly(exports_directly)
    , m_device(device)
{
}

FFmpegVulkanVideoDecoderImplementation::~FFmpegVulkanVideoDecoderImplementation()
{
    stop_completion_thread();
    if (m_copy_command_pool != VK_NULL_HANDLE)
        vkDestroyCommandPool(m_device.logical_device(), m_copy_command_pool, nullptr);
}

void FFmpegVulkanVideoDecoderImplementation::configure_codec_context(AVCodecContext& codec_context)
{
#ifdef AV_HWACCEL_FLAG_LADYBIRD_CLEAR_UNUSED_REF_FRAME_MVS
    // Only the bundled FFmpeg decodes AV1, and it is patched to know this flag.
    if (codec_id() == CodecID::AV1 && !PlatformFeatures::ProcessFeatures::the().is_enabled(PlatformFeatures::Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag))
        codec_context.hwaccel_flags |= AV_HWACCEL_FLAG_LADYBIRD_CLEAR_UNUSED_REF_FRAME_MVS;
#else
    (void)codec_context;
#endif
}

DecoderErrorOr<void> FFmpegVulkanVideoDecoderImplementation::configure_frames_context(AVHWFramesContext& frames_context)
{
    auto& vulkan_frames_context = *static_cast<AVVulkanFramesContext*>(frames_context.hwctx);

    // Storage use is only for FFmpeg's own filters, and can rule out the modifiers that export.
    vulkan_frames_context.usage = static_cast<VkImageUsageFlagBits>(vulkan_frames_context.usage & ~VK_IMAGE_USAGE_STORAGE_BIT);

    // Decoded images that no DRM format modifier can export are copied into images that can.
    m_drm_format_modifiers = {};
    if (m_exports_directly == ExportsDirectly::Yes)
        m_drm_format_modifiers = m_device.exportable_drm_format_modifiers(vulkan_frames_context.format[0], vulkan_frames_context.usage, vulkan_frames_context.img_flags, vulkan_frames_context.create_pnext, Gfx::IntSize { frames_context.width, frames_context.height });
    if (!m_drm_format_modifiers.is_empty()) {
        // FFmpeg chains the video profile in, and leaves choosing a modifier to us.
        m_drm_format_modifier_list = {};
        m_drm_format_modifier_list.sType = VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_LIST_CREATE_INFO_EXT;
        m_drm_format_modifier_list.pNext = vulkan_frames_context.create_pnext;
        m_drm_format_modifier_list.drmFormatModifierCount = m_drm_format_modifiers.size();
        m_drm_format_modifier_list.pDrmFormatModifiers = m_drm_format_modifiers.data();
        vulkan_frames_context.tiling = VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
        vulkan_frames_context.create_pnext = &m_drm_format_modifier_list;
    }
    return {};
}

// Later decodes that reference the frame advance its semaphore further, so the value its own decode signals is taken
// as soon as FFmpeg hands the frame out.
u64 FFmpegVulkanVideoDecoderImplementation::completion_value_of(AVFrame const& frame) const
{
    return semaphore_value_of(frame).value;
}

DecoderErrorOr<FFmpegVulkanVideoDecoderImplementation::DecodedOutput> FFmpegVulkanVideoDecoderImplementation::complete_frame(DecodingFrame& decoding_frame)
{
    auto& frame = *decoding_frame.frame;

    wait_for_semaphore(m_device.logical_device(), semaphore_value_of(frame).semaphore, decoding_frame.completion_value);

    auto const& frames_context = frames_context_of(frame);
    Gfx::Size<u32> size { static_cast<u32>(frame.width), static_cast<u32>(frame.height) };
    auto bit_depth = bit_depth_of(frames_context);

    // The decoded image goes back to be decoded into as soon as it has been copied.
    if (static_cast<AVVulkanFramesContext const*>(frames_context.hwctx)->tiling != VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT) {
        auto image = TRY(copy_into_exportable_image(frame));
        return DecodedOutput { image->surface(), move(image), decoding_frame.timing, size, bit_depth, decoding_frame.cicp };
    }

    return output_holding_frame(decoding_frame, TRY(surface_for_frame(frame)));
}

DecoderErrorOr<void> FFmpegVulkanVideoDecoderImplementation::prepare_to_copy_frames_from(AVFrame const& frame)
{
    auto* logical_device = m_device.logical_device();
    if (m_copy_command_pool == VK_NULL_HANDLE) {
        VkCommandPoolCreateInfo pool_info {};
        pool_info.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
        pool_info.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
        pool_info.queueFamilyIndex = m_device.compute_queue_family();
        if (vkCreateCommandPool(logical_device, &pool_info, nullptr, &m_copy_command_pool) != VK_SUCCESS)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not create a command pool for copying decoded frames"sv);
    }
    if (m_copy_command_buffer == VK_NULL_HANDLE) {
        VkCommandBufferAllocateInfo buffer_info {};
        buffer_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
        buffer_info.commandPool = m_copy_command_pool;
        buffer_info.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
        buffer_info.commandBufferCount = 1;
        if (vkAllocateCommandBuffers(logical_device, &buffer_info, &m_copy_command_buffer) != VK_SUCCESS)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not allocate a command buffer for copying decoded frames"sv);
    }

    auto const& frames_context = frames_context_of(frame);
    auto const& vulkan_frames_context = *static_cast<AVVulkanFramesContext const*>(frames_context.hwctx);
    if (vulkan_frames_context.format[1] != VK_FORMAT_UNDEFINED)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Decoded frames that span several images cannot be copied"sv);

    auto format = vulkan_frames_context.format[0];
    Gfx::IntSize size { frames_context.width, frames_context.height };
    if (m_exportable_images != nullptr && m_exportable_images->format() == format && m_exportable_images->size() == size)
        return {};
    auto drm_format = frames_context.sw_format == AV_PIX_FMT_P010 ? DRM_FORMAT_P010 : DRM_FORMAT_NV12;
    auto exportable_images = VulkanExportableImagePool::create(m_device, format, size, drm_format);
    if (exportable_images.is_error())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "Decoded frames cannot be copied for export: {}", exportable_images.error());
    m_exportable_images = exportable_images.release_value();
    return {};
}

DecoderErrorOr<NonnullRefPtr<VulkanExportableImagePool::Image>> FFmpegVulkanVideoDecoderImplementation::copy_into_exportable_image(AVFrame const& frame)
{
    TRY(prepare_to_copy_frames_from(frame));

    auto image_or_error = m_exportable_images->take_image();
    if (image_or_error.is_error())
        return DecoderError::format(DecoderErrorCategory::Memory, "Could not allocate an exportable image: {}", image_or_error.error());
    auto destination = image_or_error.release_value();

    auto& source_context = frames_context_of(frame);
    auto& source_vulkan_context = *static_cast<AVVulkanFramesContext*>(source_context.hwctx);
    auto* source = reinterpret_cast<AVVkFrame*>(frame.data[0]);

    // FFmpeg may be decoding other frames that use the image as a reference, and orders each use of it by the values of
    // its semaphore, under the frame's lock. Taking the next value under the same lock places the copy between them.
    source_vulkan_context.lock_frame(&source_context, source);
    ArmedScopeGuard unlock_source = [&] { source_vulkan_context.unlock_frame(&source_context, source); };

    VkCommandBufferBeginInfo begin_info {};
    begin_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    begin_info.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (vkBeginCommandBuffer(m_copy_command_buffer, &begin_info) != VK_SUCCESS)
        return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not begin recording a frame copy"sv);

    VkImageSubresourceRange const whole_image { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 };

    VkImageMemoryBarrier2 prepare_barriers[2] {};
    prepare_barriers[0].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    prepare_barriers[0].srcStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
    prepare_barriers[0].dstStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
    prepare_barriers[0].dstAccessMask = VK_ACCESS_2_TRANSFER_READ_BIT;
    prepare_barriers[0].oldLayout = source->layout[0];
    prepare_barriers[0].newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    prepare_barriers[0].srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    prepare_barriers[0].dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    prepare_barriers[0].image = source->img[0];
    prepare_barriers[0].subresourceRange = whole_image;

    // The image's previous contents are discarded, so whichever device last read it needs no handing back.
    prepare_barriers[1].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    prepare_barriers[1].srcStageMask = VK_PIPELINE_STAGE_2_NONE;
    prepare_barriers[1].dstStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
    prepare_barriers[1].dstAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
    prepare_barriers[1].oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    prepare_barriers[1].newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    prepare_barriers[1].srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    prepare_barriers[1].dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    prepare_barriers[1].image = destination->image();
    prepare_barriers[1].subresourceRange = whole_image;

    VkDependencyInfo prepare_dependency {};
    prepare_dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    prepare_dependency.imageMemoryBarrierCount = 2;
    prepare_dependency.pImageMemoryBarriers = prepare_barriers;
    vkCmdPipelineBarrier2(m_copy_command_buffer, &prepare_dependency);

    VkImageCopy regions[2] {};
    regions[0].srcSubresource = { VK_IMAGE_ASPECT_PLANE_0_BIT, 0, 0, 1 };
    regions[0].dstSubresource = { VK_IMAGE_ASPECT_PLANE_0_BIT, 0, 0, 1 };
    regions[0].extent = { static_cast<u32>(source_context.width), static_cast<u32>(source_context.height), 1 };
    regions[1].srcSubresource = { VK_IMAGE_ASPECT_PLANE_1_BIT, 0, 0, 1 };
    regions[1].dstSubresource = { VK_IMAGE_ASPECT_PLANE_1_BIT, 0, 0, 1 };
    regions[1].extent = { static_cast<u32>(source_context.width + 1) / 2, static_cast<u32>(source_context.height + 1) / 2, 1 };
    vkCmdCopyImage(m_copy_command_buffer, source->img[0], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, destination->image(), VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 2, regions);

    // The copy leaves the image ready for whichever device samples it next. It is shared between the queue families
    // whenever there are several, and is otherwise owned by the one family.
    auto releasing_queue_family = m_device.queue_families().size() > 1 ? VK_QUEUE_FAMILY_IGNORED : m_device.compute_queue_family();
    VkImageMemoryBarrier2 export_barrier {};
    export_barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
    export_barrier.srcStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
    export_barrier.srcAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
    export_barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    export_barrier.newLayout = VK_IMAGE_LAYOUT_GENERAL;
    export_barrier.srcQueueFamilyIndex = releasing_queue_family;
    export_barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_EXTERNAL;
    export_barrier.image = destination->image();
    export_barrier.subresourceRange = whole_image;

    VkDependencyInfo export_dependency {};
    export_dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
    export_dependency.imageMemoryBarrierCount = 1;
    export_dependency.pImageMemoryBarriers = &export_barrier;
    vkCmdPipelineBarrier2(m_copy_command_buffer, &export_dependency);

    if (vkEndCommandBuffer(m_copy_command_buffer) != VK_SUCCESS)
        return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not finish recording a frame copy"sv);

    auto semaphore = source->sem[0];
    auto copied_semaphore_value = source->sem_value[0] + 1;

    VkSemaphoreSubmitInfo wait_info {};
    wait_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
    wait_info.semaphore = semaphore;
    wait_info.value = source->sem_value[0];
    wait_info.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

    VkSemaphoreSubmitInfo signal_info {};
    signal_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
    signal_info.semaphore = semaphore;
    signal_info.value = copied_semaphore_value;
    signal_info.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

    VkCommandBufferSubmitInfo command_buffer_info {};
    command_buffer_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
    command_buffer_info.commandBuffer = m_copy_command_buffer;

    VkSubmitInfo2 submit_info {};
    submit_info.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
    submit_info.waitSemaphoreInfoCount = 1;
    submit_info.pWaitSemaphoreInfos = &wait_info;
    submit_info.commandBufferInfoCount = 1;
    submit_info.pCommandBufferInfos = &command_buffer_info;
    submit_info.signalSemaphoreInfoCount = 1;
    submit_info.pSignalSemaphoreInfos = &signal_info;

    auto logical_device = m_device.logical_device();
    auto queue_family = m_device.compute_queue_family();
    VkQueue queue = VK_NULL_HANDLE;
    vkGetDeviceQueue(logical_device, queue_family, 0, &queue);
    m_device.lock_queue(queue_family);
    auto submit_result = vkQueueSubmit2(queue, 1, &submit_info, VK_NULL_HANDLE);
    m_device.unlock_queue(queue_family);
    if (submit_result != VK_SUCCESS)
        return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not submit a frame copy"sv);

    // FFmpeg's next use of the image waits for the copy, and moves the image on from the layout the copy left it in.
    source->sem_value[0] = copied_semaphore_value;
    source->layout[0] = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
    source->access[0] = static_cast<RemoveReference<decltype(source->access[0])>>(VK_ACCESS_2_TRANSFER_READ_BIT);
    unlock_source.disarm();
    source_vulkan_context.unlock_frame(&source_context, source);

    // The command buffer is reused for the next copy.
    wait_for_semaphore(logical_device, semaphore, copied_semaphore_value);

    return destination;
}

DecoderErrorOr<NonnullRefPtr<VideoSurface>> FFmpegVulkanVideoDecoderImplementation::surface_for_frame(AVFrame const& frame)
{
    auto const& vulkan_frame = *reinterpret_cast<AVVkFrame const*>(frame.data[0]);
    u64 image_key = 0;
    static_assert(sizeof(vulkan_frame.img[0]) <= sizeof(image_key));
    memcpy(&image_key, &vulkan_frame.img[0], sizeof(vulkan_frame.img[0]));

    // The image is exported once, however many frames are decoded into it.
    return cached_surface_for_frame(frame, image_key, [&] -> DecoderErrorOr<NonnullRefPtr<VideoSurface>> {
        if (vulkan_frame.img[1] != VK_NULL_HANDLE || vulkan_frame.mem[1] != VK_NULL_HANDLE)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Decoded frames that span several images cannot be exported"sv);
        auto const& frames_context = frames_context_of(frame);
        auto format = static_cast<AVVulkanFramesContext const*>(frames_context.hwctx)->format[0];
        auto drm_format = frames_context.sw_format == AV_PIX_FMT_P010 ? DRM_FORMAT_P010 : DRM_FORMAT_NV12;
        auto dma_buf = m_device.export_image_as_dma_buf(vulkan_frame.img[0], vulkan_frame.mem[0], format, { frames_context.width, frames_context.height }, drm_format);
        if (dma_buf.is_error())
            return DecoderError::format(DecoderErrorCategory::Unknown, "Could not export a decoded image: {}", dma_buf.error());

        auto surface = VideoSurface::create_from_dma_buf(get_random<u64>(), dma_buf.release_value());
        if (surface.is_error())
            return DecoderError::format(DecoderErrorCategory::Memory, "Could not create a surface for a decoded image: {}", surface.error());
        return surface.release_value();
    });
}

namespace {

u64 image_key_of(AVFrame const& frame)
{
    auto const& vulkan_frame = *reinterpret_cast<AVVkFrame const*>(frame.data[0]);
    u64 image_key = 0;
    static_assert(sizeof(vulkan_frame.img[0]) <= sizeof(image_key));
    memcpy(&image_key, &vulkan_frame.img[0], sizeof(vulkan_frame.img[0]));
    return image_key;
}

ErrorOr<Gfx::LinuxDmaBufHandle> duplicate_of(Gfx::LinuxDmaBufHandle const& dma_buf)
{
    Gfx::LinuxDmaBufHandle duplicate;
    duplicate.size = dma_buf.size;
    duplicate.drm_format = dma_buf.drm_format;
    duplicate.modifier = dma_buf.modifier;
    for (auto const& object : dma_buf.objects)
        TRY(duplicate.objects.try_append(TRY(object.clone())));
    duplicate.planes = dma_buf.planes;
    return duplicate;
}

// An image out of the exportable image pool that a frame was copied into, which goes back into the pool when this is
// destroyed.
class FFmpegVulkanCopiedImage final : public FFmpegHardwareFrame {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit FFmpegVulkanCopiedImage(NonnullRefPtr<VulkanExportableImagePool::Image> image)
        : m_image(move(image))
    {
    }

private:
    NonnullRefPtr<VulkanExportableImagePool::Image> m_image;
};

class FFmpegVulkanHardwareDecoderSession final : public FFmpegHardwareDecoderSessionImplementation {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Whether decoded images are exported themselves, rather than copied into images that export.
    enum class ExportsDirectly : u8 {
        No,
        Yes,
    };

    static DecoderErrorOr<NonnullOwnPtr<FFmpegVulkanHardwareDecoderSession>> try_create(FFmpegFunctions const& functions, ExportsDirectly exports_directly, CodecID codec_id, ReadonlyBytes configuration)
    {
        auto* device = VulkanVideoDevice::the();
        if (device == nullptr)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "No Vulkan device can decode video in this process"sv);
        auto* device_context = TRY(device_context_for(functions, *device));
        auto session = DECODER_TRY_ALLOC(adopt_nonnull_own_or_enomem(new (nothrow) FFmpegVulkanHardwareDecoderSession(functions, exports_directly, *device, codec_id, device_context)));
        TRY(session->initialize(configuration));
        return session;
    }

    virtual ~FFmpegVulkanHardwareDecoderSession() override
    {
        if (m_copy_command_pool != VK_NULL_HANDLE)
            vkDestroyCommandPool(m_device.logical_device(), m_copy_command_pool, nullptr);
    }

private:
    FFmpegVulkanHardwareDecoderSession(FFmpegFunctions const& functions, ExportsDirectly exports_directly, VulkanVideoDevice& device, CodecID codec_id, AVBufferRef* device_context)
        : FFmpegHardwareDecoderSessionImplementation(functions, "Vulkan"sv, AV_HWDEVICE_TYPE_VULKAN, AV_PIX_FMT_VULKAN, codec_id, device_context)
        , m_exports_directly(exports_directly)
        , m_device(device)
    {
    }

    virtual void configure_codec_context(AVCodecContext& codec_context) override
    {
#ifdef AV_HWACCEL_FLAG_LADYBIRD_CLEAR_UNUSED_REF_FRAME_MVS
        // Only the bundled FFmpeg decodes AV1, and it is patched to know this flag.
        if (codec_id() == CodecID::AV1 && !PlatformFeatures::ProcessFeatures::the().is_enabled(PlatformFeatures::Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag))
            codec_context.hwaccel_flags |= AV_HWACCEL_FLAG_LADYBIRD_CLEAR_UNUSED_REF_FRAME_MVS;
#else
        (void)codec_context;
#endif
    }

    virtual DecoderErrorOr<void> configure_frames_context(AVHWFramesContext& frames_context) override
    {
        auto& vulkan_frames_context = *static_cast<AVVulkanFramesContext*>(frames_context.hwctx);

        // Storage use is only for FFmpeg's own filters, and can rule out the modifiers that export.
        vulkan_frames_context.usage = static_cast<VkImageUsageFlagBits>(vulkan_frames_context.usage & ~VK_IMAGE_USAGE_STORAGE_BIT);

        // Decoded images that no DRM format modifier can export are copied into images that can.
        m_drm_format_modifiers = {};
        if (m_exports_directly == ExportsDirectly::Yes)
            m_drm_format_modifiers = m_device.exportable_drm_format_modifiers(vulkan_frames_context.format[0], vulkan_frames_context.usage, vulkan_frames_context.img_flags, vulkan_frames_context.create_pnext, Gfx::IntSize { frames_context.width, frames_context.height });
        if (!m_drm_format_modifiers.is_empty()) {
            // FFmpeg chains the video profile in, and leaves choosing a modifier to us.
            m_drm_format_modifier_list = {};
            m_drm_format_modifier_list.sType = VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_LIST_CREATE_INFO_EXT;
            m_drm_format_modifier_list.pNext = vulkan_frames_context.create_pnext;
            m_drm_format_modifier_list.drmFormatModifierCount = m_drm_format_modifiers.size();
            m_drm_format_modifier_list.pDrmFormatModifiers = m_drm_format_modifiers.data();
            vulkan_frames_context.tiling = VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
            vulkan_frames_context.create_pnext = &m_drm_format_modifier_list;
        }
        return {};
    }

    // Later decodes that reference the frame advance its semaphore further, so the value its own decode signals is
    // taken as soon as FFmpeg hands the frame out.
    virtual u64 completion_value_of(AVFrame const& frame) const override
    {
        return semaphore_value_of(frame).value;
    }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareCompletedFrame> complete_frame(FFmpegHardwareFrame& hardware_frame, u64 completion_value) override
    {
        auto const& frame = frame_of(hardware_frame);

        wait_for_semaphore(m_device.logical_device(), semaphore_value_of(frame).semaphore, completion_value);

        auto const& frames_context = frames_context_of(frame);

        // The decoded image goes back to be decoded into as soon as it has been copied.
        if (static_cast<AVVulkanFramesContext const*>(frames_context.hwctx)->tiling != VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT) {
            auto image = TRY(copy_into_exportable_image(frame));
            auto surface = image->surface();
            auto dma_buf = duplicate_of(surface->dma_buf());
            if (dma_buf.is_error())
                return DecoderError::format(DecoderErrorCategory::Memory, "Could not duplicate an exportable image's dma-buf: {}", dma_buf.error());
            auto completed = completed_frame(frame, 0);
            completed.copy_surface = dma_buf_surface(surface->id(), dma_buf.release_value());
            completed.copy = new (nothrow) FFmpegVulkanCopiedImage(move(image));
            VERIFY(completed.copy);
            return completed;
        }

        return completed_frame(frame, image_key_of(frame));
    }

    virtual DecoderErrorOr<LadybirdMediaFFmpegHardwareSurface> export_frame(FFmpegHardwareFrame const& hardware_frame) override
    {
        auto const& frame = frame_of(hardware_frame);
        auto const& vulkan_frame = *reinterpret_cast<AVVkFrame const*>(frame.data[0]);

        // The image is exported once, however many frames are decoded into it.
        if (vulkan_frame.img[1] != VK_NULL_HANDLE || vulkan_frame.mem[1] != VK_NULL_HANDLE)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Decoded frames that span several images cannot be exported"sv);
        auto const& frames_context = frames_context_of(frame);
        auto format = static_cast<AVVulkanFramesContext const*>(frames_context.hwctx)->format[0];
        auto drm_format = frames_context.sw_format == AV_PIX_FMT_P010 ? DRM_FORMAT_P010 : DRM_FORMAT_NV12;
        auto dma_buf = m_device.export_image_as_dma_buf(vulkan_frame.img[0], vulkan_frame.mem[0], format, { frames_context.width, frames_context.height }, drm_format);
        if (dma_buf.is_error())
            return DecoderError::format(DecoderErrorCategory::Unknown, "Could not export a decoded image: {}", dma_buf.error());
        return dma_buf_surface(get_random<u64>(), dma_buf.release_value());
    }

    DecoderErrorOr<void> prepare_to_copy_frames_from(AVFrame const& frame)
    {
        auto* logical_device = m_device.logical_device();
        if (m_copy_command_pool == VK_NULL_HANDLE) {
            VkCommandPoolCreateInfo pool_info {};
            pool_info.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
            pool_info.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
            pool_info.queueFamilyIndex = m_device.compute_queue_family();
            if (vkCreateCommandPool(logical_device, &pool_info, nullptr, &m_copy_command_pool) != VK_SUCCESS)
                return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not create a command pool for copying decoded frames"sv);
        }
        if (m_copy_command_buffer == VK_NULL_HANDLE) {
            VkCommandBufferAllocateInfo buffer_info {};
            buffer_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
            buffer_info.commandPool = m_copy_command_pool;
            buffer_info.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
            buffer_info.commandBufferCount = 1;
            if (vkAllocateCommandBuffers(logical_device, &buffer_info, &m_copy_command_buffer) != VK_SUCCESS)
                return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not allocate a command buffer for copying decoded frames"sv);
        }

        auto const& frames_context = frames_context_of(frame);
        auto const& vulkan_frames_context = *static_cast<AVVulkanFramesContext const*>(frames_context.hwctx);
        if (vulkan_frames_context.format[1] != VK_FORMAT_UNDEFINED)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Decoded frames that span several images cannot be copied"sv);

        auto format = vulkan_frames_context.format[0];
        Gfx::IntSize size { frames_context.width, frames_context.height };
        if (m_exportable_images != nullptr && m_exportable_images->format() == format && m_exportable_images->size() == size)
            return {};
        auto drm_format = frames_context.sw_format == AV_PIX_FMT_P010 ? DRM_FORMAT_P010 : DRM_FORMAT_NV12;
        auto exportable_images = VulkanExportableImagePool::create(m_device, format, size, drm_format);
        if (exportable_images.is_error())
            return DecoderError::format(DecoderErrorCategory::NotImplemented, "Decoded frames cannot be copied for export: {}", exportable_images.error());
        m_exportable_images = exportable_images.release_value();
        return {};
    }

    DecoderErrorOr<NonnullRefPtr<VulkanExportableImagePool::Image>> copy_into_exportable_image(AVFrame const& frame)
    {
        TRY(prepare_to_copy_frames_from(frame));

        auto image_or_error = m_exportable_images->take_image();
        if (image_or_error.is_error())
            return DecoderError::format(DecoderErrorCategory::Memory, "Could not allocate an exportable image: {}", image_or_error.error());
        auto destination = image_or_error.release_value();

        auto& source_context = frames_context_of(frame);
        auto& source_vulkan_context = *static_cast<AVVulkanFramesContext*>(source_context.hwctx);
        auto* source = reinterpret_cast<AVVkFrame*>(frame.data[0]);

        // FFmpeg may be decoding other frames that use the image as a reference, and orders each use of it by the values of
        // its semaphore, under the frame's lock. Taking the next value under the same lock places the copy between them.
        source_vulkan_context.lock_frame(&source_context, source);
        ArmedScopeGuard unlock_source = [&] { source_vulkan_context.unlock_frame(&source_context, source); };

        VkCommandBufferBeginInfo begin_info {};
        begin_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
        begin_info.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
        if (vkBeginCommandBuffer(m_copy_command_buffer, &begin_info) != VK_SUCCESS)
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not begin recording a frame copy"sv);

        VkImageSubresourceRange const whole_image { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 };

        VkImageMemoryBarrier2 prepare_barriers[2] {};
        prepare_barriers[0].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
        prepare_barriers[0].srcStageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;
        prepare_barriers[0].dstStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
        prepare_barriers[0].dstAccessMask = VK_ACCESS_2_TRANSFER_READ_BIT;
        prepare_barriers[0].oldLayout = source->layout[0];
        prepare_barriers[0].newLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        prepare_barriers[0].srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        prepare_barriers[0].dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        prepare_barriers[0].image = source->img[0];
        prepare_barriers[0].subresourceRange = whole_image;

        // The image's previous contents are discarded, so whichever device last read it needs no handing back.
        prepare_barriers[1].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
        prepare_barriers[1].srcStageMask = VK_PIPELINE_STAGE_2_NONE;
        prepare_barriers[1].dstStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
        prepare_barriers[1].dstAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
        prepare_barriers[1].oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
        prepare_barriers[1].newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        prepare_barriers[1].srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        prepare_barriers[1].dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        prepare_barriers[1].image = destination->image();
        prepare_barriers[1].subresourceRange = whole_image;

        VkDependencyInfo prepare_dependency {};
        prepare_dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
        prepare_dependency.imageMemoryBarrierCount = 2;
        prepare_dependency.pImageMemoryBarriers = prepare_barriers;
        vkCmdPipelineBarrier2(m_copy_command_buffer, &prepare_dependency);

        VkImageCopy regions[2] {};
        regions[0].srcSubresource = { VK_IMAGE_ASPECT_PLANE_0_BIT, 0, 0, 1 };
        regions[0].dstSubresource = { VK_IMAGE_ASPECT_PLANE_0_BIT, 0, 0, 1 };
        regions[0].extent = { static_cast<u32>(source_context.width), static_cast<u32>(source_context.height), 1 };
        regions[1].srcSubresource = { VK_IMAGE_ASPECT_PLANE_1_BIT, 0, 0, 1 };
        regions[1].dstSubresource = { VK_IMAGE_ASPECT_PLANE_1_BIT, 0, 0, 1 };
        regions[1].extent = { static_cast<u32>(source_context.width + 1) / 2, static_cast<u32>(source_context.height + 1) / 2, 1 };
        vkCmdCopyImage(m_copy_command_buffer, source->img[0], VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, destination->image(), VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 2, regions);

        // The copy leaves the image ready for whichever device samples it next. It is shared between the queue families
        // whenever there are several, and is otherwise owned by the one family.
        auto releasing_queue_family = m_device.queue_families().size() > 1 ? VK_QUEUE_FAMILY_IGNORED : m_device.compute_queue_family();
        VkImageMemoryBarrier2 export_barrier {};
        export_barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2;
        export_barrier.srcStageMask = VK_PIPELINE_STAGE_2_COPY_BIT;
        export_barrier.srcAccessMask = VK_ACCESS_2_TRANSFER_WRITE_BIT;
        export_barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        export_barrier.newLayout = VK_IMAGE_LAYOUT_GENERAL;
        export_barrier.srcQueueFamilyIndex = releasing_queue_family;
        export_barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_EXTERNAL;
        export_barrier.image = destination->image();
        export_barrier.subresourceRange = whole_image;

        VkDependencyInfo export_dependency {};
        export_dependency.sType = VK_STRUCTURE_TYPE_DEPENDENCY_INFO;
        export_dependency.imageMemoryBarrierCount = 1;
        export_dependency.pImageMemoryBarriers = &export_barrier;
        vkCmdPipelineBarrier2(m_copy_command_buffer, &export_dependency);

        if (vkEndCommandBuffer(m_copy_command_buffer) != VK_SUCCESS)
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not finish recording a frame copy"sv);

        auto semaphore = source->sem[0];
        auto copied_semaphore_value = source->sem_value[0] + 1;

        VkSemaphoreSubmitInfo wait_info {};
        wait_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
        wait_info.semaphore = semaphore;
        wait_info.value = source->sem_value[0];
        wait_info.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

        VkSemaphoreSubmitInfo signal_info {};
        signal_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SUBMIT_INFO;
        signal_info.semaphore = semaphore;
        signal_info.value = copied_semaphore_value;
        signal_info.stageMask = VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT;

        VkCommandBufferSubmitInfo command_buffer_info {};
        command_buffer_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_SUBMIT_INFO;
        command_buffer_info.commandBuffer = m_copy_command_buffer;

        VkSubmitInfo2 submit_info {};
        submit_info.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO_2;
        submit_info.waitSemaphoreInfoCount = 1;
        submit_info.pWaitSemaphoreInfos = &wait_info;
        submit_info.commandBufferInfoCount = 1;
        submit_info.pCommandBufferInfos = &command_buffer_info;
        submit_info.signalSemaphoreInfoCount = 1;
        submit_info.pSignalSemaphoreInfos = &signal_info;

        auto logical_device = m_device.logical_device();
        auto queue_family = m_device.compute_queue_family();
        VkQueue queue = VK_NULL_HANDLE;
        vkGetDeviceQueue(logical_device, queue_family, 0, &queue);
        m_device.lock_queue(queue_family);
        auto submit_result = vkQueueSubmit2(queue, 1, &submit_info, VK_NULL_HANDLE);
        m_device.unlock_queue(queue_family);
        if (submit_result != VK_SUCCESS)
            return DecoderError::with_description(DecoderErrorCategory::Unknown, "Could not submit a frame copy"sv);

        // FFmpeg's next use of the image waits for the copy, and moves the image on from the layout the copy left it in.
        source->sem_value[0] = copied_semaphore_value;
        source->layout[0] = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL;
        source->access[0] = static_cast<RemoveReference<decltype(source->access[0])>>(VK_ACCESS_2_TRANSFER_READ_BIT);
        unlock_source.disarm();
        source_vulkan_context.unlock_frame(&source_context, source);

        // The command buffer is reused for the next copy.
        wait_for_semaphore(logical_device, semaphore, copied_semaphore_value);

        return destination;
    }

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

class VulkanHardwareDecoderBackend final : public FFmpegHardwareDecoderBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    VulkanHardwareDecoderBackend(FFmpegFunctions const& functions, PlatformFeatures::Feature direct_export_feature)
        : m_functions(functions)
        , m_direct_export_feature(direct_export_feature)
    {
    }

    virtual bool has_decoder(CodecID codec_id) const override
    {
        return hardware_capable_decoder(m_functions, codec_id, AV_HWDEVICE_TYPE_VULKAN) != nullptr;
    }

    virtual bool library_is_bundled() const override { return m_functions.is_bundled(); }
    virtual u32 library_version() const override { return m_functions.avcodec_version(); }

    virtual DecoderErrorOr<NonnullOwnPtr<FFmpegHardwareDecoderSession>> create_session(CodecID codec_id, ReadonlyBytes configuration) const override
    {
        // Before libavcodec 63, FFmpeg creates its images with other usage and flags than it is asked for, which the
        // DRM format modifiers chosen for them may not allow.
        auto exports_directly = FFmpegVulkanHardwareDecoderSession::ExportsDirectly::No;
        if (LIBAVCODEC_VERSION_MAJOR >= 63 && PlatformFeatures::ProcessFeatures::the().is_enabled(m_direct_export_feature))
            exports_directly = FFmpegVulkanHardwareDecoderSession::ExportsDirectly::Yes;
        return NonnullOwnPtr<FFmpegHardwareDecoderSession> { TRY(FFmpegVulkanHardwareDecoderSession::try_create(m_functions, exports_directly, codec_id, configuration)) };
    }

private:
    FFmpegFunctions const& m_functions;
    PlatformFeatures::Feature m_direct_export_feature;
};

class Backend final : public HardwareVideoDecoderBackend {
public:
    AK_ALLOC_WITH_KMALLOC;

    Backend(FFmpegFunctions const& functions, PlatformFeatures::Feature direct_export_feature)
        : m_functions(functions)
        , m_direct_export_feature(direct_export_feature)
    {
    }

    virtual Optional<DecoderCapabilities> capabilities(ParsedCodec const& codec) const override
    {
        return FFmpegVulkanVideoDecoderImplementation::capabilities(m_functions, codec);
    }

    virtual DecoderErrorOr<NonnullOwnPtr<VideoDecoder>> try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data) const override
    {
        // Before libavcodec 63, FFmpeg creates its images with other usage and flags than it is asked for, which the
        // DRM format modifiers chosen for them may not allow.
        auto exports_directly = FFmpegVulkanVideoDecoderImplementation::ExportsDirectly::No;
        if (LIBAVCODEC_VERSION_MAJOR >= 63 && PlatformFeatures::ProcessFeatures::the().is_enabled(m_direct_export_feature))
            exports_directly = FFmpegVulkanVideoDecoderImplementation::ExportsDirectly::Yes;
        return NonnullOwnPtr<VideoDecoder> { TRY(FFmpegVulkanVideoDecoderImplementation::try_create(m_functions, exports_directly, codec_id, codec_initialization_data)) };
    }

private:
    FFmpegFunctions const& m_functions;
    PlatformFeatures::Feature m_direct_export_feature;
};

}

#ifdef LADYBIRD_SYSTEM_FFMPEG_NAMESPACE

}

namespace Media::FFmpeg {

template<>
HardwareVideoDecoderBackend const* vulkan_video_decoder_backend_for_library<LIBAVCODEC_VERSION_MAJOR>(void* library_handle)
{
    using namespace FFMPEG_ABI_NAMESPACE;
    static HardwareVideoDecoderBackend const* backend = [&]() -> HardwareVideoDecoderBackend const* {
        auto const* functions = FFMPEG_ABI_NAMESPACE::FFmpegFunctions::resolved_from_library(library_handle);
        if (functions == nullptr || !library_decodes_vulkan_as_these_headers_describe(*functions))
            return nullptr;
        return new (nothrow) Backend(*functions, PlatformFeatures::Feature::VulkanVideoSystemFFmpegDirectExport);
    }();
    return backend;
}

template<>
FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend_for_library<LIBAVCODEC_VERSION_MAJOR>(void* library_handle)
{
    using namespace FFMPEG_ABI_NAMESPACE;
    static FFmpegHardwareDecoderBackend const* backend = [&]() -> FFmpegHardwareDecoderBackend const* {
        auto const* functions = FFMPEG_ABI_NAMESPACE::FFmpegFunctions::resolved_from_library(library_handle);
        if (functions == nullptr || !library_decodes_vulkan_as_these_headers_describe(*functions))
            return nullptr;
        return new (nothrow) VulkanHardwareDecoderBackend(*functions, PlatformFeatures::Feature::VulkanVideoSystemFFmpegDirectExport);
    }();
    return backend;
}

#else

HardwareVideoDecoderBackend const& vulkan_video_decoder_backend_for_bundled_ffmpeg()
{
    static NeverDestroyed<Backend> backend { FFmpegFunctions::bundled(), PlatformFeatures::Feature::VulkanVideoBundledFFmpegDirectExport };
    return *backend;
}

HardwareVideoDecoderBackend const* vulkan_video_decoder_backend_for_system_ffmpeg(FFmpegFunctions const& functions)
{
    static HardwareVideoDecoderBackend const* backend = [&]() -> HardwareVideoDecoderBackend const* {
        if (!library_decodes_vulkan_as_these_headers_describe(functions))
            return nullptr;
        return new (nothrow) Backend(functions, PlatformFeatures::Feature::VulkanVideoSystemFFmpegDirectExport);
    }();
    return backend;
}

FFmpegHardwareDecoderBackend const& vulkan_hardware_decoder_backend_for_bundled_ffmpeg()
{
    static NeverDestroyed<VulkanHardwareDecoderBackend> backend { FFmpegFunctions::bundled(), PlatformFeatures::Feature::VulkanVideoBundledFFmpegDirectExport };
    return *backend;
}

FFmpegHardwareDecoderBackend const* vulkan_hardware_decoder_backend_for_system_ffmpeg(FFmpegFunctions const& functions)
{
    static FFmpegHardwareDecoderBackend const* backend = [&]() -> FFmpegHardwareDecoderBackend const* {
        if (!library_decodes_vulkan_as_these_headers_describe(functions))
            return nullptr;
        return new (nothrow) VulkanHardwareDecoderBackend(functions, PlatformFeatures::Feature::VulkanVideoSystemFFmpegDirectExport);
    }();
    return backend;
}

bool vulkan_video_device_decodes(CodecID codec_id, u8 profile, u8 bit_depth, u32 library_version, bool checks_exportable_format)
{
    auto* device = VulkanVideoDevice::the();
    if (device == nullptr)
        return false;

    if (!device->has_enabled_extension(decode_extension_for(codec_id)))
        return false;
    // Before FFmpeg 7.1, decoding creates a sampler YCbCr conversion on the device.
    if (library_version < AV_VERSION_INT(61, 13, 100) && !device->has_sampler_ycbcr_conversion())
        return false;

    VkVideoDecodeVP9ProfileInfoKHR vp9_profile {};
    vp9_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_VP9_PROFILE_INFO_KHR;
    VkVideoDecodeAV1ProfileInfoKHR av1_profile {};
    av1_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_AV1_PROFILE_INFO_KHR;
    VkVideoDecodeH264ProfileInfoKHR h264_profile {};
    h264_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H264_PROFILE_INFO_KHR;
    VkVideoDecodeH265ProfileInfoKHR h265_profile {};
    h265_profile.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H265_PROFILE_INFO_KHR;
    VkVideoDecodeVP9CapabilitiesKHR vp9_capabilities {};
    vp9_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_VP9_CAPABILITIES_KHR;
    VkVideoDecodeAV1CapabilitiesKHR av1_capabilities {};
    av1_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_AV1_CAPABILITIES_KHR;
    VkVideoDecodeH264CapabilitiesKHR h264_capabilities {};
    h264_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H264_CAPABILITIES_KHR;
    VkVideoDecodeH265CapabilitiesKHR h265_capabilities {};
    h265_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_H265_CAPABILITIES_KHR;

    VkVideoProfileInfoKHR profile_info {};
    profile_info.sType = VK_STRUCTURE_TYPE_VIDEO_PROFILE_INFO_KHR;
    profile_info.chromaSubsampling = VK_VIDEO_CHROMA_SUBSAMPLING_420_BIT_KHR;
    VkVideoDecodeCapabilitiesKHR decode_capabilities {};
    decode_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_DECODE_CAPABILITIES_KHR;

    switch (codec_id) {
    case CodecID::VP9:
        vp9_profile.stdProfile = static_cast<StdVideoVP9Profile>(profile);
        profile_info.pNext = &vp9_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_VP9_BIT_KHR;
        decode_capabilities.pNext = &vp9_capabilities;
        break;
    case CodecID::AV1:
        av1_profile.stdProfile = static_cast<StdVideoAV1Profile>(profile);
        profile_info.pNext = &av1_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_AV1_BIT_KHR;
        decode_capabilities.pNext = &av1_capabilities;
        break;
    case CodecID::H264:
        h264_profile.stdProfileIdc = static_cast<StdVideoH264ProfileIdc>(profile);
        h264_profile.pictureLayout = VK_VIDEO_DECODE_H264_PICTURE_LAYOUT_PROGRESSIVE_KHR;
        profile_info.pNext = &h264_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_H264_BIT_KHR;
        decode_capabilities.pNext = &h264_capabilities;
        break;
    case CodecID::H265:
        h265_profile.stdProfileIdc = static_cast<StdVideoH265ProfileIdc>(profile);
        profile_info.pNext = &h265_profile;
        profile_info.videoCodecOperation = VK_VIDEO_CODEC_OPERATION_DECODE_H265_BIT_KHR;
        decode_capabilities.pNext = &h265_capabilities;
        break;
    default:
        VERIFY_NOT_REACHED();
    }

    auto component_bit_depth = component_bit_depth_for(bit_depth);
    if (!component_bit_depth.has_value())
        return false;
    profile_info.lumaBitDepth = *component_bit_depth;
    profile_info.chromaBitDepth = *component_bit_depth;

    if (!device->decodes_codec_operation(profile_info.videoCodecOperation))
        return false;
    VkVideoCapabilitiesKHR video_capabilities {};
    video_capabilities.sType = VK_STRUCTURE_TYPE_VIDEO_CAPABILITIES_KHR;
    video_capabilities.pNext = &decode_capabilities;
    if (device->video_capabilities(profile_info, video_capabilities).is_error())
        return false;

    // Decoded frames are exported as dma-bufs, but a driver may not support any modifiers for export. Check whether
    // it does to determine whether export may succeed.
    auto output_format = bit_depth == 10 ? VK_FORMAT_G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16 : VK_FORMAT_G8_B8R8_2PLANE_420_UNORM;
    if (checks_exportable_format && device->exportable_drm_format_modifiers(output_format, VulkanExportableImagePool::IMAGE_USAGE, 0, nullptr, {}).is_empty())
        return false;

    // Before FFmpeg 7.1, a device that decodes references into the output images, but cannot keep each reference in an
    // image of its own, has FFmpeg use an array of reference images that it never created.
    auto decodes_references_into_the_output = (decode_capabilities.flags & VK_VIDEO_DECODE_CAPABILITY_DPB_AND_OUTPUT_COINCIDE_BIT_KHR) != 0;
    auto keeps_references_in_separate_images = (video_capabilities.flags & VK_VIDEO_CAPABILITY_SEPARATE_REFERENCE_IMAGES_BIT_KHR) != 0;
    if (library_version < AV_VERSION_INT(61, 19, 100) && decodes_references_into_the_output && !keeps_references_in_separate_images)
        return false;

    return true;
}

#endif

}
