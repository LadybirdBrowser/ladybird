/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHardwareVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/Limits.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibThreading/Thread.h>

namespace FFMPEG_ABI_NAMESPACE {

static char const* decoder_name_for(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP9:
        return "vp9";
    case CodecID::AV1:
        return "av1";
    case CodecID::H264:
        return "h264";
    case CodecID::H265:
        return "hevc";
    default:
        return nullptr;
    }
}

AVCodec const* hardware_capable_decoder(FFmpegFunctions const& functions, CodecID codec_id, AVHWDeviceType device_type)
{
    auto const* name = decoder_name_for(codec_id);
    if (name == nullptr)
        return nullptr;
    auto const* codec = functions.avcodec_find_decoder_by_name(name);
    if (codec == nullptr)
        return nullptr;
    for (int index = 0;; index++) {
        auto const* config = functions.avcodec_get_hw_config(codec, index);
        if (config == nullptr)
            return nullptr;
        if (config->device_type == device_type && (config->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX) != 0)
            return codec;
    }
}

AVHWFramesContext& frames_context_of(AVFrame const& frame)
{
    return *reinterpret_cast<AVHWFramesContext*>(frame.hw_frames_ctx->data);
}

u8 bit_depth_of(AVHWFramesContext const& frames_context)
{
    return frames_context.sw_format == AV_PIX_FMT_P010 ? 10 : 8;
}

bool library_matches_these_headers(FFmpegFunctions const& functions)
{
    if (AV_VERSION_MAJOR(functions.avcodec_version()) != LIBAVCODEC_VERSION_MAJOR || AV_VERSION_MAJOR(functions.avutil_version()) != LIBAVUTIL_VERSION_MAJOR)
        return false;

    auto* codec_context = functions.avcodec_alloc_context3(nullptr);
    if (codec_context == nullptr)
        return false;
    auto negotiates_formats_where_expected = codec_context->get_format == functions.avcodec_default_get_format;
    functions.avcodec_free_context(&codec_context);
    return negotiates_formats_where_expected;
}

HardwareFrameContents::~HardwareFrameContents()
{
    m_functions.av_frame_free(&m_frame);
}

FFmpegHardwareVideoDecoder::FFmpegHardwareVideoDecoder(FFmpegFunctions const& functions, StringView acceleration_name, AVHWDeviceType device_type, AVPixelFormat pixel_format, CodecID codec_id, AVBufferRef* device_context, FixedArray<u8> codec_configuration)
    : m_functions(functions)
    , m_acceleration_name(acceleration_name)
    , m_device_type(device_type)
    , m_pixel_format(pixel_format)
    , m_codec_id(codec_id)
    , m_name(ffmpeg_decoder_name(functions, acceleration_name, codec_id))
    , m_device_context(device_context)
    , m_frames_awaiting_output(codec_id, codec_configuration.span())
    , m_codec_configuration(move(codec_configuration))
{
}

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::initialize(StringView completion_thread_name)
{
    m_packet = m_functions.av_packet_alloc();
    if (m_packet == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet"sv);
    m_received_frame = m_functions.av_frame_alloc();
    if (m_received_frame == nullptr)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);
    m_codec_context = TRY(create_codec_context());

    m_completion_thread = DECODER_TRY_ALLOC(Threading::Thread::try_create(completion_thread_name, [this] -> intptr_t {
        complete_frames_until_exit();
        return 0;
    }));
    m_completion_thread->start();
    return {};
}

void FFmpegHardwareVideoDecoder::stop_completion_thread()
{
    {
        MutexLocker locker { m_mutex };
        m_completion_thread_should_exit = true;
        m_condition.broadcast();
    }
    if (m_completion_thread)
        (void)m_completion_thread->join();
    m_completion_thread = nullptr;
}

FFmpegHardwareVideoDecoder::~FFmpegHardwareVideoDecoder()
{
    // The thread completes frames through the acceleration, which has been destroyed by now.
    VERIFY(m_completion_thread == nullptr);

    Vector<DecodingFrame> decoding_frames;
    while (!m_decoding_frames.is_empty())
        decoding_frames.append(m_decoding_frames.dequeue());
    free_decoding_frames(decoding_frames);
    m_outputs.clear();

    m_surfaces_by_key.clear();
    m_functions.av_buffer_unref(&m_frames_context_of_surfaces);

    m_functions.av_packet_free(&m_packet);
    m_functions.av_frame_free(&m_received_frame);
    m_functions.avcodec_free_context(&m_codec_context);
    m_functions.av_buffer_unref(&m_codec_frames_context);
}

void FFmpegHardwareVideoDecoder::set_decode_completed_callback(Function<void(DecodeCompletion)> callback)
{
    MutexLocker locker { m_mutex };
    m_decode_completed_callback = move(callback);
}

bool FFmpegHardwareVideoDecoder::has_any_decode_in_progress() const
{
    MutexLocker locker { m_mutex };
    if (!m_decoding_frames.is_empty() || m_frame_is_completing)
        return true;
    return !m_outputs.is_empty() || m_decode_failure.has_value();
}

DecoderErrorOr<AVCodecContext*> FFmpegHardwareVideoDecoder::create_codec_context()
{
    auto const* codec = hardware_capable_decoder(m_functions, m_codec_id, m_device_type);
    VERIFY(codec != nullptr);

    auto* codec_context = m_functions.avcodec_alloc_context3(codec);
    if (codec_context == nullptr)
        return DecoderError::format(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg codec context for codec {}", m_codec_id);
    ArmedScopeGuard free_codec_context = [&] { m_functions.avcodec_free_context(&codec_context); };

    TRY(set_codec_initialization_data(m_functions, *codec_context, m_codec_id, m_codec_configuration.span()));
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

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::replace_codec_context()
{
    // The frames the old context still holds back for reordering come out before the new one starts.
    m_packet->data = nullptr;
    m_packet->size = 0;
    m_packet->pts = 0;
    m_packet->dts = 0;
    if (m_functions.avcodec_send_packet(m_codec_context, m_packet) == 0)
        TRY(receive_decoded_frames(EndOfStreamIsFinal::No));

    auto* codec_context = TRY(create_codec_context());
    // Freeing the old context ends the session that its frames were decoded in, so they must have finished first.
    wait_until_frames_decoding_are_fewer_than(1);
    m_functions.avcodec_free_context(&m_codec_context);
    m_functions.av_buffer_unref(&m_codec_frames_context);
    m_codec_context = codec_context;
    m_codec_context_has_negotiated = false;
    m_codec_context_must_be_replaced = false;
    return {};
}

AVPixelFormat FFmpegHardwareVideoDecoder::negotiate_pixel_format(AVCodecContext* codec_context, AVPixelFormat const* pixel_formats)
{
    auto& decoder = *static_cast<FFmpegHardwareVideoDecoder*>(codec_context->opaque);
    if (decoder.m_codec_context_has_negotiated) {
        decoder.m_codec_context_must_be_replaced = true;
        return AV_PIX_FMT_NONE;
    }
    for (auto const* pixel_format = pixel_formats; *pixel_format != AV_PIX_FMT_NONE; pixel_format++) {
        if (*pixel_format != decoder.m_pixel_format)
            continue;
        auto result = decoder.create_frames_context(*codec_context);
        if (result.is_error()) {
            decoder.m_pixel_format_error = result.release_error();
            return AV_PIX_FMT_NONE;
        }
        decoder.m_codec_context_has_negotiated = true;
        return decoder.m_pixel_format;
    }
    decoder.m_pixel_format_error = DecoderError::format(DecoderErrorCategory::NotImplemented, "FFmpeg cannot decode this stream through {}", decoder.m_acceleration_name);
    return AV_PIX_FMT_NONE;
}

int FFmpegHardwareVideoDecoder::get_buffer(AVCodecContext* codec_context, AVFrame* frame, int flags)
{
    auto& decoder = *static_cast<FFmpegHardwareVideoDecoder*>(codec_context->opaque);

    // FFmpeg's AV1 decoder keeps its frames across a new sequence with larger frames, which would decode out of bounds.
    if (codec_context->hw_frames_ctx != nullptr) {
        auto const& frames_context = *reinterpret_cast<AVHWFramesContext const*>(codec_context->hw_frames_ctx->data);
        if (frame->width > frames_context.width || frame->height > frames_context.height) {
            decoder.m_codec_context_must_be_replaced = true;
            return AVERROR(EINVAL);
        }
    }

    return decoder.m_functions.avcodec_default_get_buffer2(codec_context, frame, flags);
}

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::create_frames_context(AVCodecContext& codec_context)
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

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::receive_coded_data(CodedFrame const& coded_frame, DecodeIntent intent)
{
    if (m_pixel_format_error.has_value())
        return *m_pixel_format_error;

    if (auto configuration = coded_frame.new_codec_configuration(); configuration.has_value() && !configuration->is_empty())
        m_codec_configuration = DECODER_TRY_ALLOC(FixedArray<u8>::create(*configuration));

    auto key = TRY(m_frames_awaiting_output.add(coded_frame, intent));
    auto result = decode_coded_frame(coded_frame, key);
    if (!m_codec_context_must_be_replaced)
        return result;

    // A new context lacks the earlier frames, so only a keyframe can start it.
    if (!coded_frame.is_keyframe())
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The stream changes its format on a frame other than a keyframe"sv);

    TRY(replace_codec_context());
    result = decode_coded_frame(coded_frame, key);
    if (result.is_error() && (result.error().category() == DecoderErrorCategory::NotImplemented || result.error().category() == DecoderErrorCategory::Memory))
        return result;
    if (result.is_error() || m_codec_context_must_be_replaced)
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "The stream changes its format on a keyframe that a new decoder cannot start from"sv);
    return {};
}

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::decode_coded_frame(CodedFrame const& coded_frame, u64 key)
{
    wait_until_frames_decoding_are_fewer_than(maximum_frames_decoding());

    auto result = send_coded_frame(m_functions, *m_codec_context, *m_packet, coded_frame, key);
    // FFmpeg takes no more until the frames it has decoded are taken out.
    if (result.is_error() && result.error().category() == DecoderErrorCategory::TryAgain) {
        TRY(receive_decoded_frames());
        result = send_coded_frame(m_functions, *m_codec_context, *m_packet, coded_frame, key);
    }
    if (result.is_error() && m_pixel_format_error.has_value())
        return *m_pixel_format_error;
    TRY(result);

    return receive_decoded_frames();
}

void FFmpegHardwareVideoDecoder::signal_end_of_stream()
{
    m_packet->data = nullptr;
    m_packet->size = 0;
    m_packet->pts = 0;
    m_packet->dts = 0;

    auto result = m_functions.avcodec_send_packet(m_codec_context, m_packet);
    VERIFY(result == 0 || result == AVERROR_EOF);
    if (auto received = receive_decoded_frames(); received.is_error()) {
        MutexLocker locker { m_mutex };
        if (!m_decode_failure.has_value())
            m_decode_failure = received.release_error();
    }
}

DecoderErrorOr<void> FFmpegHardwareVideoDecoder::receive_decoded_frames(EndOfStreamIsFinal end_of_stream_is_final)
{
    while (true) {
        auto result = m_functions.avcodec_receive_frame(m_codec_context, m_received_frame);
        if (result == AVERROR(EAGAIN))
            return {};
        if (result == AVERROR_EOF) {
            if (end_of_stream_is_final == EndOfStreamIsFinal::Yes && !m_received_end_of_stream) {
                m_received_end_of_stream = true;
                DecodingFrame end_of_stream;
                end_of_stream.generation = m_generation;
                enqueue_decoding_frame(move(end_of_stream));
            }
            return {};
        }
        if (result < 0) {
            if (m_pixel_format_error.has_value())
                return *m_pixel_format_error;
            return DecoderError::format(DecoderErrorCategory::Unknown, "FFmpeg codec encountered an unexpected error retrieving frames with code {:x}", result);
        }

        auto timing = m_frames_awaiting_output.take(m_received_frame->pts);
        if (!timing.has_value() || timing->intent == DecodeIntent::Reference) {
            m_functions.av_frame_unref(m_received_frame);
            continue;
        }

        auto* frame = m_functions.av_frame_alloc();
        if (frame == nullptr) {
            m_functions.av_frame_unref(m_received_frame);
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);
        }
        m_functions.av_frame_move_ref(frame, m_received_frame);

        DecodingFrame decoding_frame;
        decoding_frame.frame = frame;
        decoding_frame.timing = *timing;
        decoding_frame.cicp = coding_independent_code_points_of(m_functions, *m_codec_context, {});
        decoding_frame.generation = m_generation;
        decoding_frame.completion_value = completion_value_of(*frame);
        enqueue_decoding_frame(move(decoding_frame));
    }
}

void FFmpegHardwareVideoDecoder::wait_until_frames_decoding_are_fewer_than(size_t count)
{
    MutexLocker locker { m_mutex };
    auto frames_decoding = [&] { return m_decoding_frames.size() + (m_frame_is_completing ? 1 : 0); };
    while (frames_decoding() >= count && !m_completion_thread_should_exit)
        m_condition.wait();
}

void FFmpegHardwareVideoDecoder::enqueue_decoding_frame(DecodingFrame decoding_frame)
{
    MutexLocker locker { m_mutex };
    m_decoding_frames.enqueue(move(decoding_frame));
    m_condition.broadcast();
}

void FFmpegHardwareVideoDecoder::free_decoding_frames(Vector<DecodingFrame>& decoding_frames)
{
    for (auto& decoding_frame : decoding_frames)
        m_functions.av_frame_free(&decoding_frame.frame);
    decoding_frames.clear();
}

void FFmpegHardwareVideoDecoder::complete_frames_until_exit()
{
    while (true) {
        DecodingFrame decoding_frame;
        {
            MutexLocker locker { m_mutex };
            while (m_decoding_frames.is_empty() && !m_completion_thread_should_exit)
                m_condition.wait();
            if (m_completion_thread_should_exit)
                return;
            decoding_frame = m_decoding_frames.dequeue();
            m_frame_is_completing = true;
        }

        Optional<DecoderErrorOr<DecodedOutput>> output;
        if (decoding_frame.frame != nullptr) {
            output = complete_frame(decoding_frame);
            m_functions.av_frame_free(&decoding_frame.frame);
        }

        MutexLocker locker { m_mutex };
        m_frame_is_completing = false;
        auto completion = DecodeCompletion::ProducedNothing;
        if (decoding_frame.generation == m_generation) {
            if (!output.has_value()) {
                m_completed_end_of_stream = true;
            } else if (output->is_error()) {
                // The first failure is the one that says whether another decoder can take the stream over.
                if (!m_decode_failure.has_value())
                    m_decode_failure = output->release_error();
            } else if (!m_decode_failure.has_value()) {
                // Frames after a failure would go out before it, skipping the failed frame.
                m_outputs.append(output->release_value());
            }
            completion = DecodeCompletion::ProducedOutput;
        }
        auto caller_needs_waking = completion == DecodeCompletion::ProducedOutput || m_decoding_frames.is_empty();
        if (caller_needs_waking && !m_caller_is_waiting_for_output && m_decode_completed_callback)
            m_decode_completed_callback(completion);
        m_condition.broadcast();
    }
}

DecoderErrorOr<NonnullRefPtr<VideoSurface>> FFmpegHardwareVideoDecoder::cached_surface_for_frame(AVFrame const& frame, u64 key, Function<DecoderErrorOr<NonnullRefPtr<VideoSurface>>()> const& create)
{
    if (m_frames_context_of_surfaces == nullptr || m_frames_context_of_surfaces->data != frame.hw_frames_ctx->data) {
        m_surfaces_by_key.clear();
        m_functions.av_buffer_unref(&m_frames_context_of_surfaces);
        m_frames_context_of_surfaces = m_functions.av_buffer_ref(frame.hw_frames_ctx);
        if (m_frames_context_of_surfaces == nullptr)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Could not reference the exported frames' context"sv);
    }

    if (auto surface = m_surfaces_by_key.get(key); surface.has_value())
        return NonnullRefPtr { **surface };
    auto surface = TRY(create());
    DECODER_TRY_ALLOC(m_surfaces_by_key.try_set(key, surface));
    return surface;
}

DecoderErrorOr<NonnullRefPtr<VideoFrame>> FFmpegHardwareVideoDecoder::take_next_output(ColorMetadata const& container_color_metadata, Optional<AK::Duration>)
{
    TRY(receive_decoded_frames());

    MutexLocker locker { m_mutex };
    while (m_outputs.is_empty()) {
        if (m_decode_failure.has_value())
            return m_decode_failure.release_value();
        if (m_completed_end_of_stream)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "FFmpeg decoder has been flushed"sv);
        // Frames still being completed wake the caller when they come out, unless it is draining, when nothing else
        // can arrive to do so.
        if (!m_received_end_of_stream)
            return DecoderError::format(DecoderErrorCategory::NeedsMoreInput, "The {} decoder has no finished frame to hand out", m_acceleration_name);

        m_caller_is_waiting_for_output = true;
        m_condition.wait();
        m_caller_is_waiting_for_output = false;
    }

    auto const& output = m_outputs.first();
    auto storage = m_surface_budget->try_hold(output.surface, output.contents);
    if (!storage)
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "Every video surface the decoder may hand out is held elsewhere"sv);

    auto color_metadata = container_color_metadata;
    color_metadata.adopt_specified_values(output.timing.high_dynamic_range_metadata);
    color_metadata.cicp.adopt_specified_values(output.cicp);
    auto frame = DECODER_TRY_ALLOC(try_make_ref_counted<VideoFrame>(output.timing.timestamp, output.timing.duration, output.size, output.bit_depth, Subsampling::yuv420(), move(color_metadata), storage.release_nonnull()));
    m_outputs.take_first();
    return frame;
}

void FFmpegHardwareVideoDecoder::flush()
{
    m_functions.avcodec_flush_buffers(m_codec_context);
    m_frames_awaiting_output.flush();
    m_received_end_of_stream = false;

    Vector<DecodingFrame> stale_frames;
    Vector<DecodedOutput> stale_outputs;
    {
        MutexLocker locker { m_mutex };
        m_generation++;
        while (!m_decoding_frames.is_empty())
            stale_frames.append(m_decoding_frames.dequeue());
        stale_outputs = move(m_outputs);
        m_decode_failure.clear();
        m_completed_end_of_stream = false;
    }
    free_decoding_frames(stale_frames);
}

}
