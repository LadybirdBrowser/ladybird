/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareDecoderSession.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/Limits.h>

namespace FFMPEG_ABI_NAMESPACE {

FFmpegHardwareFrameImplementation::~FFmpegHardwareFrameImplementation()
{
    m_functions.av_frame_free(&m_frame);
}

FFmpegHardwareDecoderSessionImplementation::FFmpegHardwareDecoderSessionImplementation(FFmpegFunctions const& functions, StringView acceleration_name, AVHWDeviceType device_type, AVPixelFormat pixel_format, CodecID codec_id, AVBufferRef* device_context)
    : m_functions(functions)
    , m_acceleration_name(acceleration_name)
    , m_device_type(device_type)
    , m_pixel_format(pixel_format)
    , m_codec_id(codec_id)
    , m_device_context(device_context)
{
}

DecoderErrorOr<void> FFmpegHardwareDecoderSessionImplementation::initialize(ReadonlyBytes configuration)
{
    m_packet = m_functions.av_packet_alloc();
    if (m_packet == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet"sv);
    m_received_frame = m_functions.av_frame_alloc();
    if (m_received_frame == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);
    m_codec_context = TRY(create_codec_context(configuration));
    return {};
}

FFmpegHardwareDecoderSessionImplementation::~FFmpegHardwareDecoderSessionImplementation()
{
    m_functions.av_buffer_unref(&m_frames_context_of_surfaces);

    m_functions.av_packet_free(&m_packet);
    m_functions.av_frame_free(&m_received_frame);
    m_functions.avcodec_free_context(&m_replacement_codec_context);
    m_functions.avcodec_free_context(&m_codec_context);
    m_functions.av_buffer_unref(&m_codec_frames_context);
}

DecoderErrorOr<AVCodecContext*> FFmpegHardwareDecoderSessionImplementation::create_codec_context(ReadonlyBytes configuration)
{
    auto const* codec = hardware_capable_decoder(m_functions, m_codec_id, m_device_type);
    VERIFY(codec != nullptr);

    auto* codec_context = m_functions.avcodec_alloc_context3(codec);
    if (codec_context == nullptr)
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg codec context for codec {}", m_codec_id);
    ArmedScopeGuard free_codec_context = [&] { m_functions.avcodec_free_context(&codec_context); };

    TRY(set_codec_initialization_data(m_functions, *codec_context, m_codec_id, configuration));
    // The device already decodes several frames at a time, and frame threading would only hold frames back.
    VERIFY(m_functions.av_opt_set_int(codec_context, "threads", 1, 0) == 0);
    codec_context->max_pixels = MAX_VIDEO_FRAME_AREA;
    codec_context->hw_device_ctx = m_functions.av_buffer_ref(m_device_context);
    if (codec_context->hw_device_ctx == nullptr)
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to reference the FFmpeg {} device context", m_acceleration_name);
    codec_context->get_format = negotiate_pixel_format;
    codec_context->get_buffer2 = get_buffer;
    codec_context->opaque = this;
    configure_codec_context(*codec_context);

    if (m_functions.avcodec_open2(codec_context, codec, nullptr) < 0)
        return DecoderError::format(DecoderErrorCategory::Unknown, "Unknown error occurred when opening FFmpeg codec {}", m_codec_id);

    free_codec_context.disarm();
    return codec_context;
}

DecoderErrorOr<void> FFmpegHardwareDecoderSessionImplementation::create_replacement_codec_context(ReadonlyBytes configuration)
{
    VERIFY(m_replacement_codec_context == nullptr);
    m_replacement_codec_context = TRY(create_codec_context(configuration));
    return {};
}

void FFmpegHardwareDecoderSessionImplementation::replace_codec_context()
{
    VERIFY(m_replacement_codec_context != nullptr);
    m_functions.avcodec_free_context(&m_codec_context);
    m_functions.av_buffer_unref(&m_codec_frames_context);
    m_codec_context = exchange(m_replacement_codec_context, nullptr);
    m_codec_context_has_negotiated = false;
    m_codec_context_must_be_replaced = false;
}

AVPixelFormat FFmpegHardwareDecoderSessionImplementation::negotiate_pixel_format(AVCodecContext* codec_context, AVPixelFormat const* pixel_formats)
{
    auto& session = *static_cast<FFmpegHardwareDecoderSessionImplementation*>(codec_context->opaque);
    if (session.m_codec_context_has_negotiated) {
        session.m_codec_context_must_be_replaced = true;
        return AV_PIX_FMT_NONE;
    }
    for (auto const* pixel_format = pixel_formats; *pixel_format != AV_PIX_FMT_NONE; pixel_format++) {
        if (*pixel_format != session.m_pixel_format)
            continue;
        auto result = session.create_frames_context(*codec_context);
        if (result.is_error()) {
            session.m_pixel_format_error = result.release_error();
            return AV_PIX_FMT_NONE;
        }
        session.m_codec_context_has_negotiated = true;
        return session.m_pixel_format;
    }
    session.m_pixel_format_error = DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg cannot decode this stream through {}", session.m_acceleration_name);
    return AV_PIX_FMT_NONE;
}

int FFmpegHardwareDecoderSessionImplementation::get_buffer(AVCodecContext* codec_context, AVFrame* frame, int flags)
{
    auto& session = *static_cast<FFmpegHardwareDecoderSessionImplementation*>(codec_context->opaque);

    // FFmpeg's AV1 decoder keeps its frames across a new sequence with larger frames, which would decode out of bounds.
    if (codec_context->hw_frames_ctx != nullptr) {
        auto const& frames_context = *reinterpret_cast<AVHWFramesContext const*>(codec_context->hw_frames_ctx->data);
        if (frame->width > frames_context.width || frame->height > frames_context.height) {
            session.m_codec_context_must_be_replaced = true;
            return AVERROR(EINVAL);
        }
    }

    return session.m_functions.avcodec_default_get_buffer2(codec_context, frame, flags);
}

DecoderErrorOr<void> FFmpegHardwareDecoderSessionImplementation::create_frames_context(AVCodecContext& codec_context)
{
    AVBufferRef* frames_reference = nullptr;
    if (m_functions.avcodec_get_hw_frames_parameters(&codec_context, codec_context.hw_device_ctx, m_pixel_format, &frames_reference) < 0)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg cannot describe {} frames for this stream", m_acceleration_name);
    ArmedScopeGuard free_frames_reference = [&] { m_functions.av_buffer_unref(&frames_reference); };

    auto& frames_context = *reinterpret_cast<AVHWFramesContext*>(frames_reference->data);
    if (frames_context.sw_format != AV_PIX_FMT_NV12 && frames_context.sw_format != AV_PIX_FMT_P010)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The stream decodes to a format that cannot be exported"sv);
    TRY(configure_frames_context(frames_context));

    if (m_functions.av_hwframe_ctx_init(frames_reference) < 0)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg could not create {} frames", m_acceleration_name);

    VERIFY(m_codec_frames_context == nullptr);
    m_codec_frames_context = m_functions.av_buffer_ref(frames_reference);
    if (m_codec_frames_context == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not reference the decoded frames' context"sv);
    m_functions.av_buffer_unref(&codec_context.hw_frames_ctx);
    codec_context.hw_frames_ctx = frames_reference;
    free_frames_reference.disarm();
    return {};
}

DecoderErrorOr<int> FFmpegHardwareDecoderSessionImplementation::send_packet(LadybirdMediaFFmpegPacket const& ffi_packet)
{
    auto& packet = *m_packet;
    VERIFY(ffi_packet.data.size < NumericLimits<int>::max());

    packet.data = const_cast<u8*>(ffi_packet.data.data);
    packet.size = static_cast<int>(ffi_packet.data.size);
    packet.pts = ffi_packet.presentation_timestamp;
    packet.dts = AV_NOPTS_VALUE;
    if (ffi_packet.has_decode_timestamp)
        packet.dts = ffi_packet.decode_timestamp;

    ScopeGuard clear_packet_side_data { [&] { m_functions.av_packet_free_side_data(&packet); } };
    ReadonlyBytes new_extradata { ffi_packet.new_extradata.data, ffi_packet.new_extradata.size };
    if (!new_extradata.is_empty())
        TRY(add_new_extradata_to_packet(m_functions, packet, new_extradata));

    return m_functions.avcodec_send_packet(m_codec_context, &packet);
}

int FFmpegHardwareDecoderSessionImplementation::send_end_of_stream()
{
    m_packet->data = nullptr;
    m_packet->size = 0;
    m_packet->pts = 0;
    m_packet->dts = 0;

    return m_functions.avcodec_send_packet(m_codec_context, m_packet);
}

int FFmpegHardwareDecoderSessionImplementation::receive_frame(i64& presentation_timestamp)
{
    auto result = m_functions.avcodec_receive_frame(m_codec_context, m_received_frame);
    if (result == 0)
        presentation_timestamp = m_received_frame->pts;
    return result;
}

void FFmpegHardwareDecoderSessionImplementation::discard_received_frame()
{
    m_functions.av_frame_unref(m_received_frame);
}

DecoderErrorOr<LadybirdMediaFFmpegHardwareDecodingFrame> FFmpegHardwareDecoderSessionImplementation::take_received_frame()
{
    auto* frame = m_functions.av_frame_alloc();
    if (frame == nullptr) {
        m_functions.av_frame_unref(m_received_frame);
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);
    }
    m_functions.av_frame_move_ref(frame, m_received_frame);

    auto* hardware_frame = new (nothrow) FFmpegHardwareFrameImplementation(m_functions, frame);
    VERIFY(hardware_frame);
    auto cicp = coding_independent_code_points_of(m_functions, *m_codec_context, {});
    return LadybirdMediaFFmpegHardwareDecodingFrame {
        .frame = hardware_frame,
        .color_primaries = cicp.color_primaries(),
        .transfer_characteristics = cicp.transfer_characteristics(),
        .matrix_coefficients = cicp.matrix_coefficients(),
        .video_full_range_flag = cicp.video_full_range_flag(),
        .completion_value = completion_value_of(*frame),
    };
}

void FFmpegHardwareDecoderSessionImplementation::flush()
{
    m_functions.avcodec_flush_buffers(m_codec_context);
}

AVFrame const& FFmpegHardwareDecoderSessionImplementation::frame_of(FFmpegHardwareFrame const& frame)
{
    return static_cast<FFmpegHardwareFrameImplementation const&>(frame).frame();
}

LadybirdMediaFFmpegHardwareCompletedFrame FFmpegHardwareDecoderSessionImplementation::completed_frame(AVFrame const& frame, u64 surface_key)
{
    return {
        .surface_key = surface_key,
        .width = static_cast<u32>(frame.width),
        .height = static_cast<u32>(frame.height),
        .bit_depth = bit_depth_of(frames_context_of(frame)),
        .copy = nullptr,
        .copy_surface = {},
    };
}

#ifdef USE_VULKAN_DMABUF_IMAGES
LadybirdMediaFFmpegHardwareSurface FFmpegHardwareDecoderSessionImplementation::dma_buf_surface(u64 id, Gfx::LinuxDmaBufHandle dma_buf)
{
    LadybirdMediaFFmpegHardwareSurface surface {};
    VERIFY(dma_buf.objects.size() <= array_size(surface.objects));
    VERIFY(dma_buf.planes.size() <= array_size(surface.planes));

    surface.kind = LadybirdMediaFFmpegHardwareSurfaceKind::DmaBuf;
    surface.id = id;
    surface.width = dma_buf.size.width();
    surface.height = dma_buf.size.height();
    surface.modifier = dma_buf.modifier;
    surface.drm_format = dma_buf.drm_format;
    surface.object_count = static_cast<u32>(dma_buf.objects.size());
    for (size_t index = 0; index < dma_buf.objects.size(); index++)
        surface.objects[index] = dma_buf.objects[index].take_fd();
    surface.plane_count = static_cast<u32>(dma_buf.planes.size());
    for (size_t index = 0; index < dma_buf.planes.size(); index++) {
        auto const& plane = dma_buf.planes[index];
        surface.planes[index] = { plane.object_index, plane.offset, plane.pitch };
    }
    return surface;
}
#endif

DecoderErrorOr<void> FFmpegHardwareDecoderSessionImplementation::use_frames_context_of(FFmpegHardwareFrame const& hardware_frame, bool& frames_context_changed)
{
    auto const& frame = frame_of(hardware_frame);
    frames_context_changed = false;
    if (m_frames_context_of_surfaces == nullptr || m_frames_context_of_surfaces->data != frame.hw_frames_ctx->data) {
        frames_context_changed = true;
        m_functions.av_buffer_unref(&m_frames_context_of_surfaces);
        m_frames_context_of_surfaces = m_functions.av_buffer_ref(frame.hw_frames_ctx);
        if (m_frames_context_of_surfaces == nullptr)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not reference the exported frames' context"sv);
    }
    return {};
}

}
