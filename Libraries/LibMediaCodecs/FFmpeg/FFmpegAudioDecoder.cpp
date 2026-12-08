/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <LibCore/System.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/Codecs/AAC.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>

#include "FFmpegAudioDecoder.h"

namespace Media::FFmpeg {

static bool aac_audio_object_type_is_supported(ParsedCodec const& codec)
{
    auto parameters = codec.aac_parameters();
    if (!parameters.has_value() || !parameters->audio_object_type.has_value())
        return true;
    // We can't ask FFmpeg which variants of AAC are supported, so we use a set here that is likely supported instead.
    return first_is_one_of(*parameters->audio_object_type,
        Codecs::AAC::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        Codecs::AAC::SPECTRAL_BAND_REPLICATION_AUDIO_OBJECT_TYPE,
        Codecs::AAC::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE);
}

Optional<DecoderCapabilities> FFmpegAudioDecoder::capabilities(FFmpegFunctions const& functions, ParsedCodec const& codec)
{
    if (track_type_from_codec_id(codec.codec_id()) != TrackType::Audio)
        return {};
    if (codec.codec_id() == CodecID::AAC && !aac_audio_object_type_is_supported(codec))
        return {};
    if (!functions.avcodec_find_decoder(functions.ffmpeg_codec_id(codec.codec_id())))
        return {};
    return DecoderCapabilities { .smooth = true, .power_efficient = true };
}

static DecoderErrorOr<Optional<FixedArray<u8>>> maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(CodecID codec_id, ReadonlyBytes codec_configuration)
{
    if (codec_id != CodecID::AAC)
        return OptionalNone {};
    auto spectral_band_replication = Codecs::AAC::parse_explicit_spectral_band_replication(codec_configuration);
    if (!spectral_band_replication.has_value() || spectral_band_replication->output_sample_rate > spectral_band_replication->core_sample_rate)
        return OptionalNone {};
    return TRY(Codecs::AAC::create_configuration_record(spectral_band_replication->core_audio_object_type, spectral_band_replication->core_sample_rate, spectral_band_replication->channel_count, {}, spectral_band_replication->general_audio_specific_config));
}

DecoderErrorOr<NonnullOwnPtr<FFmpegAudioDecoder>> FFmpegAudioDecoder::try_create(FFmpegFunctions const& functions, CodecID codec_id, Audio::SampleSpecification const& sample_specification, ReadonlyBytes codec_initialization_data)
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

    auto replacement_initialization_data = TRY(maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(codec_id, codec_initialization_data));
    if (replacement_initialization_data.has_value())
        codec_initialization_data = replacement_initialization_data->span();
    TRY(set_codec_initialization_data(functions, *codec_context, codec_id, codec_initialization_data));
    VERIFY(functions.av_opt_set_int(codec_context, "threads", min(Core::System::hardware_concurrency(), 4u), 0) == 0);

    if (sample_specification.sample_rate() > NumericLimits<int>::max())
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "Sample rate is too large"sv);
    VERIFY(functions.av_opt_set_int(codec_context, "ar", sample_specification.sample_rate(), 0) == 0);

    if (sample_specification.channel_map().is_valid()) {
        auto channel_layout_result = FFmpegChannelLayout::from_channel_map(functions, sample_specification.channel_map());
        if (channel_layout_result.is_error())
            return DecoderError::format(DecoderErrorCategory::Invalid, channel_layout_result.error().string_literal());
        auto channel_layout = channel_layout_result.release_value();
        auto set_result = functions.av_opt_set_chlayout(codec_context, "ch_layout", &channel_layout.layout(), 0);
        if (set_result != 0)
            return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to set the channel layout"sv);
    }

    if (functions.avcodec_open2(codec_context, codec, nullptr) < 0)
        return DecoderError::format(DecoderErrorCategory::Unknown, "Unknown error occurred when opening FFmpeg codec {}", codec_id);

    packet = functions.av_packet_alloc();
    if (!packet)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg packet"sv);

    frame = functions.av_frame_alloc();
    if (!frame)
        return DecoderError::with_description(DecoderErrorCategory::Memory, "Failed to allocate FFmpeg frame"sv);

    memory_guard.disarm();
    return DECODER_TRY_ALLOC(try_make<FFmpegAudioDecoder>(functions, codec_id, codec_context, packet, frame));
}

Optional<DecoderCapabilities> FFmpegAudioDecoder::capabilities(ParsedCodec const& codec)
{
    return capabilities(FFmpegFunctions::bundled(), codec);
}

DecoderErrorOr<NonnullOwnPtr<FFmpegAudioDecoder>> FFmpegAudioDecoder::try_create(CodecID codec_id, Audio::SampleSpecification const& sample_specification, ReadonlyBytes codec_initialization_data)
{
    return try_create(FFmpegFunctions::bundled(), codec_id, sample_specification, codec_initialization_data);
}

FFmpegAudioDecoder::FFmpegAudioDecoder(FFmpegFunctions const& functions, CodecID codec_id, AVCodecContext* codec_context, AVPacket* packet, AVFrame* frame)
    : m_functions(functions)
    , m_codec_id(codec_id)
    , m_name(ffmpeg_decoder_name(functions, "Software"sv, codec_id))
    , m_codec_context(codec_context)
    , m_packet(packet)
    , m_frame(frame)
{
}

FFmpegAudioDecoder::~FFmpegAudioDecoder()
{
    m_functions.av_packet_free(&m_packet);
    m_functions.av_frame_free(&m_frame);
    m_functions.avcodec_free_context(&m_codec_context);
}

DecoderErrorOr<void> FFmpegAudioDecoder::receive_coded_data(CodedFrame const& coded_frame)
{
    auto coded_data = coded_frame.data();
    VERIFY(coded_data.size() < NumericLimits<int>::max());

    m_packet->data = const_cast<u8*>(coded_data.data());
    m_packet->size = static_cast<int>(coded_data.size());
    m_packet->pts = coded_frame.decoded_start_timestamp().to_microseconds();
    m_packet->dts = coded_frame.decode_timestamp().to_microseconds();

    ScopeGuard clear_packet_side_data { [&] { m_functions.av_packet_free_side_data(m_packet); } };
    auto new_codec_configuration = coded_frame.new_codec_configuration();
    if (new_codec_configuration.has_value() && !new_codec_configuration->is_empty()) {
        auto replacement_configuration = TRY(maybe_remove_aac_sbr_when_extension_sampling_frequency_is_invalid(m_codec_id, *new_codec_configuration));
        if (replacement_configuration.has_value())
            new_codec_configuration = replacement_configuration->span();
        TRY(add_new_extradata_to_packet(m_functions, *m_packet, *new_codec_configuration));
    }

    auto result = m_functions.avcodec_send_packet(m_codec_context, m_packet);
    switch (result) {
    case 0:
        m_discard_intervals.add_intervals_for_frame(coded_frame);
        return {};
    case AVERROR(EAGAIN):
        return DecoderError::with_description(DecoderErrorCategory::TryAgain, "FFmpeg decoder cannot decode any more data until frames have been retrieved"sv);
    case AVERROR_EOF:
        return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "FFmpeg decoder has been flushed"sv);
    case AVERROR(EINVAL):
        return DecoderError::with_description(DecoderErrorCategory::Invalid, "FFmpeg codec has not been opened"sv);
    case AVERROR(ENOMEM):
        return DecoderError::with_description(DecoderErrorCategory::Memory, "FFmpeg codec ran out of internal memory"sv);
    default:
        return DecoderError::with_description(DecoderErrorCategory::Corrupted, "FFmpeg codec reports that the data is corrupted"sv);
    }
}

void FFmpegAudioDecoder::signal_end_of_stream()
{
    m_packet->data = nullptr;
    m_packet->size = 0;
    m_packet->pts = 0;
    m_packet->dts = 0;

    auto result = m_functions.avcodec_send_packet(m_codec_context, m_packet);
    VERIFY(result == 0 || result == AVERROR_EOF);
}

template<typename T>
static float float_sample_from_frame_data(u8** data, size_t plane, size_t index);

template<>
float float_sample_from_frame_data<u8>(u8** data, size_t plane, size_t index)
{
    return static_cast<float>(data[plane][index] - 128) / 128;
}

template<typename T>
requires(IsSigned<T>)
static float float_sample_from_frame_data(u8** data, size_t plane, size_t index)
{
    auto* pointer = reinterpret_cast<T*>(data[plane]);
    constexpr float inverse_peak = 1.0f / (static_cast<float>(NumericLimits<T>::max()) + 1.0f);
    return static_cast<float>(pointer[index]) * inverse_peak;
}

template<typename T>
requires(IsFloatingPoint<T>)
static float float_sample_from_frame_data(u8** data, size_t plane, size_t index)
{
    auto* pointer = reinterpret_cast<T*>(data[plane]);
    return pointer[index];
}

DecoderErrorOr<void> FFmpegAudioDecoder::receive_next_frame()
{
    auto result = m_functions.avcodec_receive_frame(m_codec_context, m_frame);
    switch (result) {
    case 0:
        break;
    case AVERROR(EAGAIN):
        return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "FFmpeg decoder has no frames available, send more input"sv);
    case AVERROR_EOF:
        return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "FFmpeg decoder has been flushed"sv);
    case AVERROR(EINVAL):
        return DecoderError::with_description(DecoderErrorCategory::Invalid, "FFmpeg codec has not been opened"sv);
    default:
        return DecoderError::format(DecoderErrorCategory::Unknown, "FFmpeg codec encountered an unexpected error retrieving frames with code {:x}", result);
    }
    VERIFY(m_frame->nb_samples >= 0);
    // Until its specification is known, the frame counts as consumed so a failure below cannot leave it readable.
    m_frame_read_offset = static_cast<size_t>(m_frame->nb_samples);

    i64 sample_rate = 0;
    VERIFY(m_functions.av_opt_get_int(m_codec_context, "ar", 0, &sample_rate) == 0);
    if (sample_rate <= 0 || sample_rate > NumericLimits<u32>::max())
        return DecoderError::corrupted("FFmpeg decoder created a frame with an invalid sample rate"sv);

    auto channel_layout = FFmpegChannelLayout::from_opt(m_functions, m_codec_context, "ch_layout");
    auto channel_map_result = channel_layout.to_channel_map();
    if (channel_map_result.is_error())
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, channel_map_result.error().string_literal());

    m_frame_sample_specification = Audio::SampleSpecification(static_cast<u32>(sample_rate), channel_map_result.release_value());
    m_frame_read_offset = 0;
    return {};
}

DecoderErrorOr<void> FFmpegAudioDecoder::write_next_block(AudioBlock& block)
{
    while (true) {
        TRY(write_block_up_to_next_discard_boundary(block));
        if (!m_discard_intervals.should_discard(block))
            return {};
    }
}

DecoderErrorOr<void> FFmpegAudioDecoder::write_block_up_to_next_discard_boundary(AudioBlock& block)
{
    VERIFY(m_frame->nb_samples >= 0);
    if (m_frame_read_offset >= static_cast<size_t>(m_frame->nb_samples))
        TRY(receive_next_frame());

    auto const& sample_specification = m_frame_sample_specification;
    auto format = static_cast<AVSampleFormat>(m_frame->format);
    auto is_planar = m_functions.av_sample_fmt_is_planar(format) != 0;
    auto planar_format = m_functions.av_get_planar_sample_fmt(format);

    auto total_frame_count = static_cast<size_t>(m_frame->nb_samples);
    auto channel_count = static_cast<size_t>(sample_specification.channel_map().channel_count());
    auto timestamp = AK::Duration::from_microseconds(m_frame->pts);
    timestamp += AK::Duration::from_time_units(AK::clamp_to<i64>(m_frame_read_offset), 1, sample_specification.sample_rate());

    auto frame_count = min(total_frame_count - m_frame_read_offset, AudioBlock::max_frame_count(channel_count));
    frame_count = m_discard_intervals.frames_until_next_boundary(timestamp, sample_specification.sample_rate(), frame_count);
    block.initialize(sample_specification, timestamp, frame_count);

    auto sample_size = [&] {
        switch (planar_format) {
        case AV_SAMPLE_FMT_U8P:
            return sizeof(u8);
        case AV_SAMPLE_FMT_S16P:
            return sizeof(i16);
        case AV_SAMPLE_FMT_S32P:
            return sizeof(i32);
        case AV_SAMPLE_FMT_FLTP:
            return sizeof(float);
        case AV_SAMPLE_FMT_DBLP:
            return sizeof(double);
        case AV_SAMPLE_FMT_S64P:
            return sizeof(i64);
        default:
            VERIFY_NOT_REACHED();
        }
    }();

    VERIFY(m_frame->linesize[0] > 0);
    if (is_planar)
        VERIFY(static_cast<size_t>(m_frame->linesize[0]) >= total_frame_count * sample_size);
    else
        VERIFY(static_cast<size_t>(m_frame->linesize[0]) >= total_frame_count * channel_count * sample_size);

    for (size_t channel = 0; channel < channel_count; ++channel) {
        auto channel_data = block.channel_data(channel);
        for (size_t frame = 0; frame < frame_count; ++frame) {
            auto source_frame = m_frame_read_offset + frame;
            size_t plane = 0;
            size_t index_in_plane = (source_frame * channel_count) + channel;
            if (is_planar) {
                plane = channel;
                index_in_plane = source_frame;
            }

            auto float_sample = [&] {
                switch (planar_format) {
                case AV_SAMPLE_FMT_U8P:
                    return float_sample_from_frame_data<u8>(m_frame->extended_data, plane, index_in_plane);
                case AV_SAMPLE_FMT_S16P:
                    return float_sample_from_frame_data<i16>(m_frame->extended_data, plane, index_in_plane);
                case AV_SAMPLE_FMT_S32P:
                    return float_sample_from_frame_data<i32>(m_frame->extended_data, plane, index_in_plane);
                case AV_SAMPLE_FMT_FLTP:
                    return float_sample_from_frame_data<float>(m_frame->extended_data, plane, index_in_plane);
                case AV_SAMPLE_FMT_DBLP:
                    return float_sample_from_frame_data<double>(m_frame->extended_data, plane, index_in_plane);
                case AV_SAMPLE_FMT_S64P:
                    return float_sample_from_frame_data<i64>(m_frame->extended_data, plane, index_in_plane);
                default:
                    VERIFY_NOT_REACHED();
                }
            }();
            channel_data[frame] = float_sample;
        }
    }

    m_frame_read_offset += frame_count;
    return {};
}

void FFmpegAudioDecoder::flush()
{
    m_functions.avcodec_flush_buffers(m_codec_context);
    m_functions.av_frame_unref(m_frame);
    m_frame_read_offset = 0;
    m_discard_intervals.clear();
}

}
