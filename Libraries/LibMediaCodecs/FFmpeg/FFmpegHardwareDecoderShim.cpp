/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderSession.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderShim.h>

#ifdef AK_OS_WINDOWS
#    include <LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.h>
#endif
#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibGfx/VulkanContext.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#    include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoderBackend.h>
#    include <LibMediaCodecs/Vulkan/VulkanVideoDevice.h>
#endif
#ifdef USE_VAAPI
#    include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoder.h>
#    include <LibMediaCodecs/VAAPI/VAAPIDisplay.h>
#endif

static_assert(IsPOD<LadybirdMediaFFmpegHardwareResult>);
static_assert(IsPOD<LadybirdMediaFFmpegHardwareDecodingFrame>);
static_assert(IsPOD<LadybirdMediaFFmpegHardwareCompletedFrame>);
static_assert(IsPOD<LadybirdMediaFFmpegHardwareSurface>);
static_assert(sizeof(LadybirdMediaFFmpegHardwareResult) == 24);
static_assert(offsetof(LadybirdMediaFFmpegHardwareResult, error_code) == 4);
static_assert(offsetof(LadybirdMediaFFmpegHardwareResult, description) == 8);
static_assert(offsetof(LadybirdMediaFFmpegHardwareResult, description_length) == 16);
static_assert(sizeof(LadybirdMediaFFmpegHardwareDecodingFrame) == 24);
static_assert(offsetof(LadybirdMediaFFmpegHardwareDecodingFrame, color_primaries) == 8);
static_assert(offsetof(LadybirdMediaFFmpegHardwareDecodingFrame, video_full_range_flag) == 11);
static_assert(offsetof(LadybirdMediaFFmpegHardwareDecodingFrame, completion_value) == 16);
static_assert(sizeof(LadybirdMediaFFmpegHardwareCompletedFrame) == 152);
static_assert(offsetof(LadybirdMediaFFmpegHardwareCompletedFrame, width) == 8);
static_assert(offsetof(LadybirdMediaFFmpegHardwareCompletedFrame, height) == 12);
static_assert(offsetof(LadybirdMediaFFmpegHardwareCompletedFrame, bit_depth) == 16);
static_assert(offsetof(LadybirdMediaFFmpegHardwareCompletedFrame, copy) == 24);
static_assert(offsetof(LadybirdMediaFFmpegHardwareCompletedFrame, copy_surface) == 32);
static_assert(sizeof(LadybirdMediaFFmpegHardwareSurface) == 120);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, texture) == 8);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, id) == 16);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, width) == 24);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, modifier) == 32);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, drm_format) == 40);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, objects) == 48);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, plane_count) == 64);
static_assert(offsetof(LadybirdMediaFFmpegHardwareSurface, planes) == 68);

using namespace Media;
using namespace Media::FFmpeg;

static LadybirdMediaFFmpegHardwareResult with_status(LadybirdMediaFFmpegStatus status, i32 error_code = 0)
{
    return { .status = status, .category = DecoderErrorCategory::Unknown, .error_code = error_code, .description = nullptr, .description_length = 0 };
}

static LadybirdMediaFFmpegHardwareResult success()
{
    return with_status(LadybirdMediaFFmpegStatus::Success);
}

static LadybirdMediaFFmpegHardwareResult failure(DecoderError const& error)
{
    auto description = error.description();
    auto* description_copy = static_cast<u8*>(kmalloc(HeapPartition::Buffer, max(description.length(), 1uz)));
    VERIFY(description_copy);
    description.bytes().copy_to({ description_copy, description.length() });
    return {
        .status = LadybirdMediaFFmpegStatus::Failed,
        .category = error.category(),
        .error_code = 0,
        .description = description_copy,
        .description_length = description.length(),
    };
}

template<typename T>
static LadybirdMediaFFmpegHardwareResult result_of(DecoderErrorOr<T> const& result)
{
    if (result.is_error())
        return failure(result.error());
    return success();
}

static LadybirdMediaFFmpegHardwareResult result_of_ffmpeg_call(int result)
{
    switch (result) {
    case 0:
        return success();
    case AVERROR(EAGAIN):
        return with_status(LadybirdMediaFFmpegStatus::TryAgain, result);
    case AVERROR_EOF:
        return with_status(LadybirdMediaFFmpegStatus::EndOfFile, result);
    case AVERROR(EINVAL):
        return with_status(LadybirdMediaFFmpegStatus::InvalidArgument, result);
    case AVERROR(ENOMEM):
        return with_status(LadybirdMediaFFmpegStatus::OutOfMemory, result);
    default:
        return with_status(LadybirdMediaFFmpegStatus::OtherError, result);
    }
}

FFmpegHardwareDecoderBackend const* ladybird_media_ffmpeg_hardware_backend(LadybirdMediaFFmpegHardwareAcceleration acceleration, [[maybe_unused]] LadybirdMediaFFmpegHardwareLibrary library)
{
    switch (acceleration) {
    case LadybirdMediaFFmpegHardwareAcceleration::D3D12VA:
#ifdef AK_OS_WINDOWS
        if (library == LadybirdMediaFFmpegHardwareLibrary::Bundled)
            return &d3d12va_hardware_decoder_backend();
#endif
        return nullptr;
    case LadybirdMediaFFmpegHardwareAcceleration::VAAPI:
#ifdef USE_VAAPI
        return vaapi_hardware_decoder_backend(library);
#else
        return nullptr;
#endif
    case LadybirdMediaFFmpegHardwareAcceleration::Vulkan:
#ifdef USE_VULKAN_DMABUF_IMAGES
        return vulkan_hardware_decoder_backend(library);
#else
        return nullptr;
#endif
    }
    VERIFY_NOT_REACHED();
}

bool ladybird_media_ffmpeg_hardware_backend_has_decoder(FFmpegHardwareDecoderBackend const* backend, CodecID codec_id)
{
    return backend->has_decoder(codec_id);
}

bool ladybird_media_ffmpeg_hardware_backend_library_is_bundled(FFmpegHardwareDecoderBackend const* backend)
{
    return backend->library_is_bundled();
}

u32 ladybird_media_ffmpeg_hardware_backend_library_version(FFmpegHardwareDecoderBackend const* backend)
{
    return backend->library_version();
}

void ladybird_media_ffmpeg_hardware_result_release(LadybirdMediaFFmpegHardwareResult* result)
{
    kfree(result->description);
    result->description = nullptr;
    result->description_length = 0;
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_create(FFmpegHardwareDecoderBackend const* backend, CodecID codec_id, LadybirdMediaBytes configuration, FFmpegHardwareDecoderSession** session)
{
    auto new_session = backend->create_session(codec_id, { configuration.data, configuration.size });
    if (new_session.is_error())
        return failure(new_session.error());
    *session = new_session.release_value().leak_ptr();
    return success();
}

void ladybird_media_ffmpeg_hardware_session_destroy(FFmpegHardwareDecoderSession* session)
{
    delete session;
}

size_t ladybird_media_ffmpeg_hardware_session_maximum_frames_decoding(FFmpegHardwareDecoderSession const* session)
{
    return session->maximum_frames_decoding();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_send_packet(FFmpegHardwareDecoderSession* session, LadybirdMediaFFmpegPacket const* packet)
{
    auto result = session->send_packet(*packet);
    if (result.is_error())
        return failure(result.error());
    return result_of_ffmpeg_call(result.value());
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_send_end_of_stream(FFmpegHardwareDecoderSession* session)
{
    return result_of_ffmpeg_call(session->send_end_of_stream());
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_receive_frame(FFmpegHardwareDecoderSession* session, i64* presentation_timestamp)
{
    return result_of_ffmpeg_call(session->receive_frame(*presentation_timestamp));
}

void ladybird_media_ffmpeg_hardware_session_discard_received_frame(FFmpegHardwareDecoderSession* session)
{
    session->discard_received_frame();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_take_received_frame(FFmpegHardwareDecoderSession* session, LadybirdMediaFFmpegHardwareDecodingFrame* decoding_frame)
{
    auto result = session->take_received_frame();
    if (result.is_error())
        return failure(result.error());
    *decoding_frame = result.value();
    return success();
}

bool ladybird_media_ffmpeg_hardware_session_codec_context_must_be_replaced(FFmpegHardwareDecoderSession const* session)
{
    return session->codec_context_must_be_replaced();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_pixel_format_error(FFmpegHardwareDecoderSession const* session)
{
    auto const& error = session->pixel_format_error();
    if (error.has_value())
        return failure(error.value());
    return success();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_create_replacement_codec_context(FFmpegHardwareDecoderSession* session, LadybirdMediaBytes configuration)
{
    return result_of(session->create_replacement_codec_context({ configuration.data, configuration.size }));
}

void ladybird_media_ffmpeg_hardware_session_replace_codec_context(FFmpegHardwareDecoderSession* session)
{
    session->replace_codec_context();
}

void ladybird_media_ffmpeg_hardware_session_flush(FFmpegHardwareDecoderSession* session)
{
    session->flush();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_complete_frame(FFmpegHardwareDecoderSession* session, FFmpegHardwareFrame* frame, u64 completion_value, LadybirdMediaFFmpegHardwareCompletedFrame* completed_frame)
{
    auto result = session->complete_frame(*frame, completion_value);
    if (result.is_error())
        return failure(result.error());
    *completed_frame = result.value();
    return success();
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_use_frames_context_of(FFmpegHardwareDecoderSession* session, FFmpegHardwareFrame const* frame, bool* frames_context_changed)
{
    return result_of(session->use_frames_context_of(*frame, *frames_context_changed));
}

LadybirdMediaFFmpegHardwareResult ladybird_media_ffmpeg_hardware_session_export_frame(FFmpegHardwareDecoderSession* session, FFmpegHardwareFrame const* frame, LadybirdMediaFFmpegHardwareSurface* surface)
{
    auto result = session->export_frame(*frame);
    if (result.is_error())
        return failure(result.error());
    *surface = result.value();
    return success();
}

void ladybird_media_ffmpeg_hardware_frame_release(FFmpegHardwareFrame* frame)
{
    delete frame;
}

bool ladybird_media_vaapi_display_exists()
{
#ifdef USE_VAAPI
    return VAAPIDisplay::the() != nullptr;
#else
    return false;
#endif
}

bool ladybird_media_vaapi_display_decodes_profile([[maybe_unused]] LadybirdMediaVAAPIProfile profile, [[maybe_unused]] u8 bit_depth)
{
#ifdef USE_VAAPI
    auto const* display = VAAPIDisplay::the();
    return display != nullptr && display->decodes_profile(profile, bit_depth);
#else
    return false;
#endif
}

#ifdef USE_VULKAN_DMABUF_IMAGES
// Creates the process's device on the first of the machine's Vulkan devices that it can be created on.
static bool create_on_first_capable_vulkan_device(u32 api_version, Function<bool(VkPhysicalDevice)> const& create_on)
{
    VkApplicationInfo application_info {};
    application_info.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    application_info.apiVersion = api_version;
    VkInstanceCreateInfo instance_info {};
    instance_info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    instance_info.pApplicationInfo = &application_info;
    VkInstance instance = VK_NULL_HANDLE;
    if (vkCreateInstance(&instance_info, nullptr, &instance) != VK_SUCCESS)
        return false;
    ScopeGuard destroy_instance = [&] { vkDestroyInstance(instance, nullptr); };

    u32 count = 0;
    vkEnumeratePhysicalDevices(instance, &count, nullptr);
    Vector<VkPhysicalDevice> physical_devices;
    physical_devices.resize(count);
    vkEnumeratePhysicalDevices(instance, &count, physical_devices.data());
    for (auto* physical_device : physical_devices) {
        if (create_on(physical_device))
            return true;
    }
    return false;
}
#endif

bool ladybird_media_vaapi_display_create_for_testing()
{
#ifdef USE_VAAPI
    static NeverDestroyed<Mutex> mutex;
    MutexLocker locker { *mutex };
    if (VAAPIDisplay::the() != nullptr)
        return true;
    return create_on_first_capable_vulkan_device(VK_API_VERSION_1_1, [](VkPhysicalDevice physical_device) {
        auto render_node = Gfx::render_node_of(physical_device);
        return render_node.has_value() && !VAAPIDisplay::create_for_process(render_node.value()).is_error();
    });
#else
    return false;
#endif
}

bool ladybird_media_vulkan_video_device_exists()
{
#ifdef USE_VULKAN_DMABUF_IMAGES
    return VulkanVideoDevice::the() != nullptr;
#else
    return false;
#endif
}

bool ladybird_media_vulkan_video_device_decodes([[maybe_unused]] CodecID codec_id, [[maybe_unused]] u8 profile, [[maybe_unused]] u8 bit_depth, [[maybe_unused]] u32 library_version, [[maybe_unused]] bool checks_exportable_format)
{
#ifdef USE_VULKAN_DMABUF_IMAGES
    return vulkan_video_device_decodes(codec_id, profile, bit_depth, library_version, checks_exportable_format);
#else
    return false;
#endif
}

bool ladybird_media_vulkan_video_device_create_for_testing()
{
#ifdef USE_VULKAN_DMABUF_IMAGES
    static NeverDestroyed<Mutex> mutex;
    MutexLocker locker { *mutex };
    if (VulkanVideoDevice::the() != nullptr)
        return true;
    return create_on_first_capable_vulkan_device(VK_API_VERSION_1_3, [](VkPhysicalDevice physical_device) {
        return !VulkanVideoDevice::create_for_process(Gfx::gpu_device_identity_of(physical_device)).is_error();
    });
#else
    return false;
#endif
}
