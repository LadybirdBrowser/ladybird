/*
 * Copyright (c) 2024, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <LibCore/System.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

#include "FFmpegVideoDecoder.h"
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/Limits.h>

namespace Media::FFmpeg {

Optional<DecoderCapabilities> FFmpegVideoDecoder::capabilities(FFmpegFunctions const& functions, ParsedCodec const& codec)
{
    if (track_type_from_codec_id(codec.codec_id()) != TrackType::Video)
        return {};
    if (!functions.avcodec_find_decoder(functions.ffmpeg_codec_id(codec.codec_id())))
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = false };
}

DecoderErrorOr<NonnullOwnPtr<FFmpegVideoDecoder>> FFmpegVideoDecoder::try_create(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    AVCodecContext* codec_context = nullptr;
    AVPacket* packet = nullptr;
    AVFrame* frame = nullptr;
    ArmedScopeGuard memory_guard {
        [&] {
            functions.avcodec_free_context(&codec_context);
            functions.av_packet_free(&packet);
            functions.av_frame_free(&frame);
        }
    };

    auto const* codec = functions.avcodec_find_decoder(functions.ffmpeg_codec_id(codec_id));
    if (!codec)
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "Could not find FFmpeg decoder for codec {}", codec_id);

    codec_context = functions.avcodec_alloc_context3(codec);
    if (!codec_context)
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg codec context for codec {}", codec_id);

    Optional<Codecs::H265::BaseLayerRestriction> base_layer_restriction;
    if (codec_id == CodecID::H265 && !PlatformFeatures::ProcessFeatures::is_enabled_in_current_process(PlatformFeatures::Feature::SystemFFmpegH265AlphaLayers))
        base_layer_restriction = Codecs::H265::BaseLayerRestriction {};

    auto configuration_for_ffmpeg = codec_initialization_data;
    Optional<ByteBuffer> restricted_configuration;
    if (base_layer_restriction.has_value())
        restricted_configuration = DECODER_TRY_ALLOC(base_layer_restriction.value().restricted_configuration(codec_initialization_data));
    if (restricted_configuration.has_value())
        configuration_for_ffmpeg = restricted_configuration.value().bytes();
    TRY(set_codec_initialization_data(functions, *codec_context, codec_id, configuration_for_ffmpeg));
    VERIFY(functions.av_opt_set_int(codec_context, "threads", min(Core::System::hardware_concurrency(), 4u), 0) == 0);
    // Frame threading and dav1d's frame delay hold decoded frames back until more coded data arrives.
    VERIFY(functions.av_opt_set_int(codec_context, "thread_type", FF_THREAD_SLICE, 0) == 0);
    i64 flags = 0;
    VERIFY(functions.av_opt_get_int(codec_context, "flags", 0, &flags) == 0);
    VERIFY(functions.av_opt_set_int(codec_context, "flags", flags | AV_CODEC_FLAG_LOW_DELAY, 0) == 0);
    VERIFY(functions.av_opt_set_int(codec_context, "max_pixels", MAX_VIDEO_FRAME_AREA, 0) == 0);

    if (functions.avcodec_open2(codec_context, codec, nullptr) < 0)
        return DecoderError::format(DecoderErrorCategory::Unknown, "Unknown error occurred when opening FFmpeg codec {}", codec_id);

    packet = functions.av_packet_alloc();
    if (!packet)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet"sv);

    frame = functions.av_frame_alloc();
    if (!frame)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);

    auto frame_pool_result = VideoFramePool::create();
    if (frame_pool_result.is_error())
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to create a video frame pool: {}", frame_pool_result.release_error());

    memory_guard.disarm();
    return DECODER_TRY_ALLOC(try_make<FFmpegVideoDecoder>(functions, codec_id, codec_initialization_data, codec_context, packet, frame, frame_pool_result.release_value(), move(base_layer_restriction)));
}

Optional<DecoderCapabilities> FFmpegVideoDecoder::capabilities(ParsedCodec const& codec)
{
    return capabilities(FFmpegFunctions::bundled(), codec);
}

DecoderErrorOr<NonnullOwnPtr<FFmpegVideoDecoder>> FFmpegVideoDecoder::try_create(CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    return try_create(FFmpegFunctions::bundled(), codec_id, codec_initialization_data);
}

FFmpegVideoDecoder::FFmpegVideoDecoder(FFmpegFunctions const& functions, CodecID codec_id, ReadonlyBytes codec_initialization_data, AVCodecContext* codec_context, AVPacket* packet, AVFrame* frame, NonnullRefPtr<VideoFramePool> frame_pool, Optional<Codecs::H265::BaseLayerRestriction> base_layer_restriction)
    : m_functions(functions)
    , m_name(ffmpeg_decoder_name(functions, "Software"sv, codec_id))
    , m_base_layer_restriction(move(base_layer_restriction))
    , m_decodes_alpha_layers(codec_id == CodecID::H265 && !m_base_layer_restriction.has_value())
    , m_codec_context(codec_context)
    , m_packet(packet)
    , m_frame(frame)
    , m_frame_pool(move(frame_pool))
    , m_frames_awaiting_output(codec_id, codec_initialization_data)
{
}

FFmpegVideoDecoder::~FFmpegVideoDecoder()
{
    m_frame_pool->shed_storage();
    m_functions.av_packet_free(&m_packet);
    m_functions.av_frame_free(&m_frame);
    m_functions.avcodec_free_context(&m_codec_context);
}

DecoderErrorOr<void> FFmpegVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    auto key = TRY(m_frames_awaiting_output.add(coded_frame, intent));
    if (m_base_layer_restriction.has_value()) {
        if (auto restricted_frame = DECODER_TRY_ALLOC(m_base_layer_restriction.value().restricted_frame(coded_frame)); restricted_frame.has_value())
            return send_coded_frame(m_functions, *m_codec_context, *m_packet, restricted_frame.value(), key);
    }
    return send_coded_frame(m_functions, *m_codec_context, *m_packet, coded_frame, key);
}

void FFmpegVideoDecoder::signal_end_of_stream()
{
    m_packet->data = nullptr;
    m_packet->size = 0;
    m_packet->pts = 0;
    m_packet->dts = 0;

    auto result = m_functions.avcodec_send_packet(m_codec_context, m_packet);
    VERIFY(result == 0 || result == AVERROR_EOF);
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> FFmpegVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, [[maybe_unused]] Optional<AK::Duration> target)
{
    while (!m_pending_frame.has_value()) {
        auto result = m_functions.avcodec_receive_frame(m_codec_context, m_frame);

        switch (result) {
        case 0: {
            auto frame = m_frames_awaiting_output.take(m_frame->pts);
            if (!frame.has_value()) {
                dbgln("FFmpegVideoDecoder: Dropping a frame whose timing was forgotten");
                continue;
            }
            if (frame->intent == DecodeIntent::Reference)
                continue;
            m_pending_frame = frame.release_value();
            break;
        }
        case AVERROR(EAGAIN):
            return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "FFmpeg decoder has no frames available, send more input"sv);
        case AVERROR_EOF:
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "FFmpeg decoder has been flushed"sv);
        case AVERROR(EINVAL):
            return DecoderError::with_description(DecoderErrorCategory::Invalid, "FFmpeg codec has not been opened"sv);
        default:
            return DecoderError::format(DecoderErrorCategory::Unknown, "FFmpeg codec encountered an unexpected error retrieving frames with code {:x}", result);
        }
    }

    auto color_metadata = container_color_metadata;
    color_metadata.adopt_specified_values(m_pending_frame->high_dynamic_range_metadata);
    color_metadata.cicp = coding_independent_code_points_of(m_functions, *m_codec_context, container_color_metadata.cicp);

    auto pixel_format = static_cast<AVPixelFormat>(m_frame->format);
    auto bit_depth = [&]() -> Optional<u8> {
        switch (pixel_format) {
        case AV_PIX_FMT_YUV420P:
        case AV_PIX_FMT_YUV422P:
        case AV_PIX_FMT_YUV444P:
        case AV_PIX_FMT_YUVJ420P:
        case AV_PIX_FMT_YUVJ422P:
        case AV_PIX_FMT_YUVJ444P:
        case AV_PIX_FMT_GBRP:
        case AV_PIX_FMT_GRAY8:
        case AV_PIX_FMT_YUVA420P:
        case AV_PIX_FMT_YUVA422P:
        case AV_PIX_FMT_YUVA444P:
            return 8;
        case AV_PIX_FMT_YUV420P10:
        case AV_PIX_FMT_YUV422P10:
        case AV_PIX_FMT_YUV444P10:
        case AV_PIX_FMT_GBRP10:
        case AV_PIX_FMT_GRAY10:
        case AV_PIX_FMT_YUVA420P10:
        case AV_PIX_FMT_YUVA422P10:
        case AV_PIX_FMT_YUVA444P10:
            return 10;
        case AV_PIX_FMT_YUV420P12:
        case AV_PIX_FMT_YUV422P12:
        case AV_PIX_FMT_YUV444P12:
        case AV_PIX_FMT_GBRP12:
        case AV_PIX_FMT_GRAY12:
        case AV_PIX_FMT_YUVA422P12:
        case AV_PIX_FMT_YUVA444P12:
            return 12;
        default:
            return {};
        }
    }();
    if (!bit_depth.has_value())
        return DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg decoder produced an unsupported pixel format {}", to_underlying(pixel_format));

    auto subsampling = [&] {
        switch (pixel_format) {
        case AV_PIX_FMT_YUV420P:
        case AV_PIX_FMT_YUV420P10:
        case AV_PIX_FMT_YUV420P12:
        case AV_PIX_FMT_YUVJ420P:
        case AV_PIX_FMT_YUVA420P:
        case AV_PIX_FMT_YUVA420P10:
        // A picture with no chroma is given the smallest chroma planes there are.
        case AV_PIX_FMT_GRAY8:
        case AV_PIX_FMT_GRAY10:
        case AV_PIX_FMT_GRAY12:
            return Subsampling::yuv420();
        case AV_PIX_FMT_YUV422P:
        case AV_PIX_FMT_YUV422P10:
        case AV_PIX_FMT_YUV422P12:
        case AV_PIX_FMT_YUVJ422P:
        case AV_PIX_FMT_YUVA422P:
        case AV_PIX_FMT_YUVA422P10:
        case AV_PIX_FMT_YUVA422P12:
            return Subsampling::yuv422();
        default:
            return Subsampling::yuv444();
        }
    }();

    Optional<Gfx::AlphaType> alpha_type;
    if (m_decodes_alpha_layers && first_is_one_of(pixel_format, AV_PIX_FMT_YUVA420P, AV_PIX_FMT_YUVA422P, AV_PIX_FMT_YUVA444P, AV_PIX_FMT_YUVA420P10, AV_PIX_FMT_YUVA422P10, AV_PIX_FMT_YUVA444P10, AV_PIX_FMT_YUVA422P12, AV_PIX_FMT_YUVA444P12))
        alpha_type = m_pending_frame->alpha_type;

    Gfx::IntSize size { m_frame->width, m_frame->height };
    auto layout_result = frame_plane_layout(size, *bit_depth, subsampling, alpha_type.has_value());
    if (layout_result.is_error())
        return DecoderError::format(DecoderErrorCategory::Invalid, "Failed to compute video frame plane layout: {}", layout_result.release_error());
    auto layout = layout_result.release_value();

    auto acquired_slot = m_frame_pool->try_acquire(layout.total_byte_count);
    if (!acquired_slot.has_value())
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video frame slot is held elsewhere"sv);

    auto yuv_data = DECODER_TRY_ALLOC(yuv_data_in_slot(acquired_slot->bytes, size, *bit_depth, subsampling, color_metadata.cicp, alpha_type));
    TRY(copy_pending_frame_into(yuv_data));

    auto frame = DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(m_pending_frame->timestamp, m_pending_frame->duration, size.to_type<u32>(), *bit_depth, subsampling, move(color_metadata), acquired_slot->storage, alpha_type));
    m_pending_frame.clear();
    return frame;
}

DecoderErrorOr<void> FFmpegVideoDecoder::copy_pending_frame_into(Gfx::YUVData& yuv_data)
{
    auto size = Gfx::Size<u32> { m_frame->width, m_frame->height };
    auto y_plane_size = size.to_type<size_t>();
    auto uv_plane_size = yuv_data.subsampling().subsampled_size(size).to_type<size_t>();

    Bytes buffers[] = { yuv_data.y_data(), yuv_data.u_data(), yuv_data.v_data(), {} };
    Gfx::Size<size_t> plane_sizes[] = { y_plane_size, uv_plane_size, uv_plane_size, y_plane_size };
    u32 plane_count = 3;
    if (auto const& alpha_plane = yuv_data.alpha_plane(); alpha_plane.has_value()) {
        buffers[3] = alpha_plane.value().data;
        plane_count = 4;
    }

    auto component_size = yuv_data.bit_depth() <= 8 ? 1 : 2;

    auto pixel_format = static_cast<AVPixelFormat>(m_frame->format);
    auto has_chroma = !first_is_one_of(pixel_format, AV_PIX_FMT_GRAY8, AV_PIX_FMT_GRAY10, AV_PIX_FMT_GRAY12);

    for (u32 plane = 0; plane < plane_count; plane++) {
        if (plane > 0 && !has_chroma) {
            // The chroma planes of a picture without chroma are filled with the level that adds no color.
            auto neutral_chroma = 1u << (yuv_data.bit_depth() - 1);
            if (component_size == 1)
                buffers[plane].fill(static_cast<u8>(neutral_chroma));
            else
                buffers[plane].reinterpret<u16>().fill(static_cast<u16>(neutral_chroma));
            continue;
        }

        VERIFY(m_frame->linesize[plane] != 0);
        if (m_frame->linesize[plane] < 0)
            return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Reversed scanlines are not supported"sv);

        auto plane_size = plane_sizes[plane];
        auto const* source = m_frame->data[plane];
        VERIFY(source != nullptr);
        auto destination = buffers[plane];

        auto output_line_size = plane_size.width() * component_size;
        VERIFY(output_line_size <= static_cast<size_t>(m_frame->linesize[plane]));
        VERIFY(destination.size() >= output_line_size * plane_size.height());

        auto* dest_ptr = destination.data();
        for (size_t row = 0; row < plane_size.height(); row++) {
            memcpy(dest_ptr, source, output_line_size);
            source += m_frame->linesize[plane];
            dest_ptr += output_line_size;
        }
    }

    return {};
}

void FFmpegVideoDecoder::flush()
{
    m_functions.avcodec_flush_buffers(m_codec_context);
    m_pending_frame.clear();
    m_frames_awaiting_output.flush();
}

}
