/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/FFmpeg/FFmpegDecoderShim.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
#    include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#endif

static_assert(AV_NUM_DATA_POINTERS >= 4);
static_assert(IsPOD<LadybirdMediaFFmpegResult>);
static_assert(IsPOD<LadybirdMediaFFmpegDecoderOptions>);
static_assert(IsPOD<LadybirdMediaFFmpegPacket>);
static_assert(IsPOD<LadybirdMediaFFmpegVideoFrame>);
static_assert(IsPOD<LadybirdMediaFFmpegAudioFrame>);
static_assert(sizeof(LadybirdMediaFFmpegResult) == 24);
static_assert(offsetof(LadybirdMediaFFmpegResult, error_code) == 4);
static_assert(offsetof(LadybirdMediaFFmpegResult, message) == 8);
static_assert(sizeof(LadybirdMediaFFmpegDecoderOptions) == 32);
static_assert(offsetof(LadybirdMediaFFmpegDecoderOptions, max_pixel_count) == 8);
static_assert(offsetof(LadybirdMediaFFmpegDecoderOptions, sample_rate) == 20);
static_assert(offsetof(LadybirdMediaFFmpegDecoderOptions, channel_map) == 24);
static_assert(sizeof(LadybirdMediaFFmpegPacket) == 56);
static_assert(offsetof(LadybirdMediaFFmpegPacket, decode_timestamp) == 32);
static_assert(offsetof(LadybirdMediaFFmpegPacket, new_extradata) == 40);
static_assert(sizeof(LadybirdMediaFFmpegVideoFrame) == 80);
static_assert(offsetof(LadybirdMediaFFmpegVideoFrame, plane_line_sizes) == 32);
static_assert(offsetof(LadybirdMediaFFmpegVideoFrame, presentation_timestamp) == 56);
static_assert(offsetof(LadybirdMediaFFmpegVideoFrame, pixel_format) == 68);
static_assert(offsetof(LadybirdMediaFFmpegVideoFrame, video_full_range_flag) == 72);
static_assert(sizeof(LadybirdMediaFFmpegAudioFrame) == 32);
static_assert(offsetof(LadybirdMediaFFmpegAudioFrame, presentation_timestamp) == 16);
static_assert(offsetof(LadybirdMediaFFmpegAudioFrame, sample_format) == 24);

namespace Media::FFmpeg {

class FFmpegDecoderSession {
public:
    AK_ALLOC_WITH_KMALLOC;

    FFmpegDecoderSession(FFmpegFunctions const& functions, AVCodecContext* codec_context, AVPacket* packet, AVFrame* frame)
        : functions(functions)
        , codec_context(codec_context)
        , packet(packet)
        , frame(frame)
    {
    }

    ~FFmpegDecoderSession()
    {
        functions.av_packet_free(&packet);
        functions.av_frame_free(&frame);
        functions.avcodec_free_context(&codec_context);
    }

    FFmpegFunctions const& functions;
    AVCodecContext* codec_context;
    AVPacket* packet;
    AVFrame* frame;
};

}

using namespace Media;
using namespace Media::FFmpeg;

static LadybirdMediaFFmpegResult with_status(LadybirdMediaFFmpegStatus status, i32 error_code = 0)
{
    return { .status = status, .category = DecoderErrorCategory::Unknown, .error_code = error_code, .message = { nullptr, 0 } };
}

static LadybirdMediaFFmpegResult success()
{
    return with_status(LadybirdMediaFFmpegStatus::Success);
}

static LadybirdMediaFFmpegResult failure(DecoderErrorCategory category, StringView message)
{
    return {
        .status = LadybirdMediaFFmpegStatus::Failed,
        .category = category,
        .error_code = 0,
        .message = { reinterpret_cast<u8 const*>(message.characters_without_null_termination()), message.length() },
    };
}

static LadybirdMediaFFmpegResult result_of_ffmpeg_call(int result)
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

static ReadonlyBytes bytes_of(LadybirdMediaBytes bytes)
{
    return { bytes.data, bytes.size };
}

static LadybirdMediaFFmpegResult set_extradata(FFmpegFunctions const& functions, AVCodecContext& codec_context, CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (codec_initialization_data.is_empty())
        return success();
    if (codec_initialization_data.size() > NumericLimits<int>::max())
        return failure(DecoderErrorCategory::Corrupted, "Codec initialization data is too large"sv);

    auto* parameters = functions.avcodec_parameters_alloc();
    if (!parameters)
        return failure(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg codec parameters"sv);
    ScopeGuard free_parameters = [&] { functions.avcodec_parameters_free(&parameters); };

    parameters->codec_type = ffmpeg_media_type_from_track_type(track_type_from_codec_id(codec_id));
    parameters->codec_id = functions.ffmpeg_codec_id(codec_id);
    parameters->extradata = static_cast<u8*>(functions.av_malloc(codec_initialization_data.size() + AV_INPUT_BUFFER_PADDING_SIZE));
    if (!parameters->extradata)
        return failure(DecoderErrorCategory::Memory, "Failed to allocate codec initialization data buffer for FFmpeg codec"sv);
    parameters->extradata_size = static_cast<int>(codec_initialization_data.size());
    codec_initialization_data.copy_to({ parameters->extradata, codec_initialization_data.size() });
    memset(parameters->extradata + codec_initialization_data.size(), 0, AV_INPUT_BUFFER_PADDING_SIZE);

    if (functions.avcodec_parameters_to_context(&codec_context, parameters) < 0)
        return failure(DecoderErrorCategory::Memory, "Failed to apply codec initialization data to FFmpeg codec"sv);
    return success();
}

FFmpegFunctions const* ladybird_media_ffmpeg_bundled_library()
{
    return &FFmpegFunctions::bundled();
}

FFmpegFunctions const* ladybird_media_ffmpeg_system_library()
{
#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
    auto const* library = SystemFFmpeg::the();
    if (library == nullptr)
        return nullptr;
    return &library->functions();
#else
    return nullptr;
#endif
}

bool ladybird_media_ffmpeg_library_is_bundled(FFmpegFunctions const* functions)
{
    return functions->is_bundled();
}

u32 ladybird_media_ffmpeg_library_version(FFmpegFunctions const* functions)
{
    return functions->avcodec_version();
}

bool ladybird_media_ffmpeg_library_has_decoder(FFmpegFunctions const* functions, CodecID codec_id)
{
    return functions->avcodec_find_decoder(functions->ffmpeg_codec_id(codec_id)) != nullptr;
}

bool ladybird_media_ffmpeg_library_uses_openh264(FFmpegFunctions const* functions)
{
    auto const* openh264 = functions->avcodec_find_decoder_by_name("libopenh264");
    return openh264 && functions->avcodec_find_decoder(functions->ffmpeg_codec_id(CodecID::H264)) == openh264;
}

bool ladybird_media_ffmpeg_decodes_h265_alpha_layers()
{
    return PlatformFeatures::ProcessFeatures::is_enabled_in_current_process(PlatformFeatures::Feature::SystemFFmpegH265AlphaLayers);
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_create(FFmpegFunctions const* library, CodecID codec_id, LadybirdMediaBytes extradata, LadybirdMediaFFmpegDecoderOptions const* options, FFmpegDecoderSession** session)
{
    auto const& functions = *library;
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
        return with_status(LadybirdMediaFFmpegStatus::DecoderNotFound);

    codec_context = functions.avcodec_alloc_context3(codec);
    if (!codec_context)
        return with_status(LadybirdMediaFFmpegStatus::CodecContextAllocationFailed);

    if (auto result = set_extradata(functions, *codec_context, codec_id, bytes_of(extradata)); result.status != LadybirdMediaFFmpegStatus::Success)
        return result;
    VERIFY(functions.av_opt_set_int(codec_context, "threads", options->thread_count, 0) == 0);
    if (options->decodes_with_low_delay) {
        VERIFY(functions.av_opt_set_int(codec_context, "thread_type", FF_THREAD_SLICE, 0) == 0);
        i64 flags = 0;
        VERIFY(functions.av_opt_get_int(codec_context, "flags", 0, &flags) == 0);
        VERIFY(functions.av_opt_set_int(codec_context, "flags", flags | AV_CODEC_FLAG_LOW_DELAY, 0) == 0);
    }
    if (options->limits_pixel_count)
        VERIFY(functions.av_opt_set_int(codec_context, "max_pixels", options->max_pixel_count, 0) == 0);
    if (options->sets_sample_rate) {
        VERIFY(functions.av_opt_set_int(codec_context, "ar", options->sample_rate, 0) == 0);
        // FFmpeg needs the packet time base to advance the output timestamp when it skips samples.
        VERIFY(functions.av_opt_set_q(codec_context, "pkt_timebase", { 1, 1'000'000'000 }, 0) == 0);
    }

    if (options->channel_map) {
        auto channel_layout_result = FFmpegChannelLayout::from_channel_map(functions, *options->channel_map);
        if (channel_layout_result.is_error())
            return failure(DecoderErrorCategory::Invalid, channel_layout_result.error().string_literal());
        auto channel_layout = channel_layout_result.release_value();
        auto set_result = functions.av_opt_set_chlayout(codec_context, "ch_layout", &channel_layout.layout(), 0);
        if (set_result != 0)
            return failure(DecoderErrorCategory::Memory, "Failed to set the channel layout"sv);
    }

    if (functions.avcodec_open2(codec_context, codec, nullptr) < 0)
        return with_status(LadybirdMediaFFmpegStatus::CodecOpenFailed);

    packet = functions.av_packet_alloc();
    if (!packet)
        return failure(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet"sv);

    frame = functions.av_frame_alloc();
    if (!frame)
        return failure(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);

    auto* new_session = new (nothrow) FFmpegDecoderSession(functions, codec_context, packet, frame);
    VERIFY(new_session);
    memory_guard.disarm();
    *session = new_session;
    return success();
}

void ladybird_media_ffmpeg_decoder_destroy(FFmpegDecoderSession* session)
{
    delete session;
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_send_packet(FFmpegDecoderSession* session, LadybirdMediaFFmpegPacket const* ffi_packet)
{
    auto const& functions = session->functions;
    auto& packet = *session->packet;
    VERIFY(ffi_packet->data.size < NumericLimits<int>::max());

    packet.data = const_cast<u8*>(ffi_packet->data.data);
    packet.size = static_cast<int>(ffi_packet->data.size);
    packet.pts = ffi_packet->presentation_timestamp;
    packet.dts = AV_NOPTS_VALUE;
    if (ffi_packet->has_decode_timestamp)
        packet.dts = ffi_packet->decode_timestamp;

    ScopeGuard clear_packet_side_data { [&] { functions.av_packet_free_side_data(&packet); } };
    auto new_extradata = bytes_of(ffi_packet->new_extradata);
    if (!new_extradata.is_empty()) {
        auto* packet_extradata = functions.av_packet_new_side_data(&packet, AV_PKT_DATA_NEW_EXTRADATA, new_extradata.size());
        if (!packet_extradata)
            return failure(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet extradata"sv);
        new_extradata.copy_to({ packet_extradata, new_extradata.size() });
    }

    return result_of_ffmpeg_call(functions.avcodec_send_packet(session->codec_context, &packet));
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_send_end_of_stream(FFmpegDecoderSession* session)
{
    auto& packet = *session->packet;
    packet.data = nullptr;
    packet.size = 0;
    packet.pts = 0;
    packet.dts = 0;

    return result_of_ffmpeg_call(session->functions.avcodec_send_packet(session->codec_context, &packet));
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_receive_frame(FFmpegDecoderSession* session)
{
    return result_of_ffmpeg_call(session->functions.avcodec_receive_frame(session->codec_context, session->frame));
}

static LadybirdMediaFFmpegPixelFormat pixel_format_of(AVPixelFormat format)
{
    switch (format) {
#define PIXEL_FORMAT(name)  \
    case AV_PIX_FMT_##name: \
        return LadybirdMediaFFmpegPixelFormat::name;
        PIXEL_FORMAT(YUV420P)
        PIXEL_FORMAT(YUV422P)
        PIXEL_FORMAT(YUV444P)
        PIXEL_FORMAT(YUVJ420P)
        PIXEL_FORMAT(YUVJ422P)
        PIXEL_FORMAT(YUVJ444P)
        PIXEL_FORMAT(GBRP)
        PIXEL_FORMAT(GRAY8)
        PIXEL_FORMAT(YUVA420P)
        PIXEL_FORMAT(YUVA422P)
        PIXEL_FORMAT(YUVA444P)
        PIXEL_FORMAT(YUV420P10)
        PIXEL_FORMAT(YUV422P10)
        PIXEL_FORMAT(YUV444P10)
        PIXEL_FORMAT(GBRP10)
        PIXEL_FORMAT(GRAY10)
        PIXEL_FORMAT(YUVA420P10)
        PIXEL_FORMAT(YUVA422P10)
        PIXEL_FORMAT(YUVA444P10)
        PIXEL_FORMAT(YUV420P12)
        PIXEL_FORMAT(YUV422P12)
        PIXEL_FORMAT(YUV444P12)
        PIXEL_FORMAT(GBRP12)
        PIXEL_FORMAT(GRAY12)
        PIXEL_FORMAT(YUVA422P12)
        PIXEL_FORMAT(YUVA444P12)
#undef PIXEL_FORMAT
    default:
        return LadybirdMediaFFmpegPixelFormat::Unsupported;
    }
}

void ladybird_media_ffmpeg_decoder_video_frame(FFmpegDecoderSession const* session, LadybirdMediaFFmpegVideoFrame* video_frame)
{
    auto const& frame = *session->frame;
    for (size_t plane = 0; plane < 4; plane++) {
        video_frame->plane_data[plane] = frame.data[plane];
        video_frame->plane_line_sizes[plane] = frame.linesize[plane];
    }
    video_frame->width = frame.width;
    video_frame->height = frame.height;
    video_frame->presentation_timestamp = frame.pts;
    video_frame->ffmpeg_pixel_format = frame.format;
    video_frame->pixel_format = pixel_format_of(static_cast<AVPixelFormat>(frame.format));

    auto cicp = coding_independent_code_points_of(session->functions, *session->codec_context, {});
    video_frame->color_primaries = cicp.color_primaries();
    video_frame->transfer_characteristics = cicp.transfer_characteristics();
    video_frame->matrix_coefficients = cicp.matrix_coefficients();
    video_frame->video_full_range_flag = cicp.video_full_range_flag();
}

static LadybirdMediaFFmpegSampleFormat sample_format_of(AVSampleFormat format)
{
    switch (format) {
    case AV_SAMPLE_FMT_U8P:
        return LadybirdMediaFFmpegSampleFormat::U8;
    case AV_SAMPLE_FMT_S16P:
        return LadybirdMediaFFmpegSampleFormat::S16;
    case AV_SAMPLE_FMT_S32P:
        return LadybirdMediaFFmpegSampleFormat::S32;
    case AV_SAMPLE_FMT_FLTP:
        return LadybirdMediaFFmpegSampleFormat::Float;
    case AV_SAMPLE_FMT_DBLP:
        return LadybirdMediaFFmpegSampleFormat::Double;
    case AV_SAMPLE_FMT_S64P:
        return LadybirdMediaFFmpegSampleFormat::S64;
    default:
        return LadybirdMediaFFmpegSampleFormat::Unsupported;
    }
}

void ladybird_media_ffmpeg_decoder_audio_frame(FFmpegDecoderSession const* session, LadybirdMediaFFmpegAudioFrame* audio_frame)
{
    auto const& functions = session->functions;
    auto const& frame = *session->frame;
    auto format = static_cast<AVSampleFormat>(frame.format);
    audio_frame->planes = frame.extended_data;
    audio_frame->first_plane_line_size = frame.linesize[0];
    audio_frame->frame_count = frame.nb_samples;
    audio_frame->presentation_timestamp = frame.pts;
    audio_frame->is_planar = functions.av_sample_fmt_is_planar(format) != 0;
    audio_frame->sample_format = sample_format_of(functions.av_get_planar_sample_fmt(format));
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_audio_frame_specification(FFmpegDecoderSession const* session, i64* sample_rate, Audio::ChannelMap* channel_map)
{
    VERIFY(session->functions.av_opt_get_int(session->codec_context, "ar", 0, sample_rate) == 0);

    auto channel_layout = FFmpegChannelLayout::from_opt(session->functions, session->codec_context, "ch_layout");
    auto channel_map_result = channel_layout.to_channel_map();
    if (channel_map_result.is_error())
        return failure(DecoderErrorCategory::NotImplemented, channel_map_result.error().string_literal());
    *channel_map = channel_map_result.release_value();
    return success();
}

u32 ladybird_media_ffmpeg_decoder_audio_frame_plane_count_up_to(FFmpegDecoderSession const* session, u32 maximum_plane_count)
{
    return audio_frame_plane_count_up_to(session->functions, *session->frame, maximum_plane_count);
}

void ladybird_media_ffmpeg_decoder_flush(FFmpegDecoderSession* session)
{
    session->functions.avcodec_flush_buffers(session->codec_context);
}

void ladybird_media_ffmpeg_decoder_release_frame(FFmpegDecoderSession* session)
{
    session->functions.av_frame_unref(session->frame);
}

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)

void ladybird_media_ffmpeg_load_system_library()
{
    SystemFFmpeg::load();
}

LadybirdMediaFFmpegResult ladybird_media_ffmpeg_library_load_from_path(LadybirdMediaBytes path, SystemFFmpeg** library)
{
    auto library_or_error = SystemFFmpeg::try_load(ByteString { bytes_of(path) });
    if (library_or_error.is_error())
        return failure(library_or_error.error().category(), "Could not load the library"sv);
    *library = library_or_error.release_value().leak_ptr();
    return success();
}

FFmpegFunctions const* ladybird_media_ffmpeg_loaded_library_functions(SystemFFmpeg const* library)
{
    return &library->functions();
}

void ladybird_media_ffmpeg_loaded_library_destroy(SystemFFmpeg* library)
{
    delete library;
}

#endif
