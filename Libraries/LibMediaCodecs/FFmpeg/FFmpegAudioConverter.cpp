/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibAudio/SampleSpecification.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioConverter.h>
#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/Limits.h>

extern "C" {
#include <libswresample/swresample.h>
}

namespace Media::FFmpeg {

FFmpegAudioConverter::FFmpegAudioConverter() = default;

ErrorOr<NonnullOwnPtr<FFmpegAudioConverter>> FFmpegAudioConverter::try_create()
{
    return adopt_nonnull_own_or_enomem(new (nothrow) FFmpegAudioConverter());
}

ErrorOr<void> FFmpegAudioConverter::set_output_sample_specification(Audio::SampleSpecification specification)
{
    if (audio_sample_rate_is_outside_limits(specification.sample_rate()))
        return Error::from_string_literal("Audio sample rate is outside the supported range");
    return set_sample_specifications(m_input_sample_specification, specification);
}

ErrorOr<void> FFmpegAudioConverter::set_input_sample_specification(Audio::SampleSpecification specification)
{
    if (audio_sample_rate_is_outside_limits(specification.sample_rate()))
        return Error::from_string_literal("Audio sample rate is outside the supported range");
    return set_sample_specifications(specification, m_output_sample_specification);
}

// libswresample's remix matrices are always this many channels square, whatever the layouts' channel counts.
static constexpr size_t libswresample_matrix_size = 64;

// libswresample refuses channels in no known position, and between different speakers, a layout with no front speaker or
// half of a speaker pair.
static ErrorOr<bool> libswresample_can_remix(AVChannelLayout const& input_layout, AVChannelLayout const& output_layout)
{
    if (static_cast<size_t>(input_layout.nb_channels) > libswresample_matrix_size || static_cast<size_t>(output_layout.nb_channels) > libswresample_matrix_size)
        return false;
    Vector<double> matrix;
    TRY(matrix.try_resize(libswresample_matrix_size * libswresample_matrix_size));
    auto result = FFmpegFunctions::bundled().swr_build_matrix2(&input_layout, &output_layout, AK::Sqrt1_2<double>, AK::Sqrt1_2<double>,
        0.0, 1.0, 1.0, matrix.data(), libswresample_matrix_size, AV_MATRIX_ENCODING_NONE, nullptr);
    return result >= 0;
}

// A layout libswresample can't remix is taken as the default for its channel count, if the count has one.
static ErrorOr<FFmpegChannelLayout> remixable_channel_layout(Audio::ChannelMap const& channel_map)
{
    auto const& functions = FFmpegFunctions::bundled();
    auto layout = TRY(FFmpegChannelLayout::from_channel_map(functions, channel_map));
    auto other_speakers = TRY(FFmpegChannelLayout::from_channel_map(functions,
        channel_map == Audio::ChannelMap::mono() ? Audio::ChannelMap::stereo() : Audio::ChannelMap::mono()));
    if (TRY(libswresample_can_remix(layout.layout(), other_speakers.layout())))
        return layout;
    auto default_channel_map = Audio::ChannelMap::default_for_channel_count(channel_map.channel_count());
    if (!default_channel_map.is_valid())
        return layout;
    return FFmpegChannelLayout::from_channel_map(functions, default_channel_map);
}

static ErrorOr<void> remix_by_channel_index(SwrContext* context, size_t input_channel_count, size_t output_channel_count)
{
    Vector<double> matrix;
    TRY(matrix.try_resize(input_channel_count * output_channel_count));
    for (size_t channel = 0; channel < min(input_channel_count, output_channel_count); channel++)
        matrix[(channel * input_channel_count) + channel] = 1.0;
    auto result = FFmpegFunctions::bundled().swr_set_matrix(context, matrix.data(), static_cast<int>(input_channel_count));
    if (result < 0)
        return Error::from_string_view(av_error_code_to_string(result));
    return {};
}

ErrorOr<void> FFmpegAudioConverter::set_sample_specifications(Audio::SampleSpecification input, Audio::SampleSpecification output)
{
    auto conversion_is_needed = input.is_valid() && output.is_valid() && input != output;
    if (m_input_sample_specification == input && m_output_sample_specification == output && (!conversion_is_needed || m_context != nullptr))
        return {};

    ArmedScopeGuard free_context = { [&] {
        FFmpegFunctions::bundled().swr_free(&m_context);
        VERIFY(m_context == nullptr);
    } };

    m_input_sample_specification = input;
    m_output_sample_specification = output;
    if (!m_input_sample_specification.is_valid() || !m_output_sample_specification.is_valid())
        return {};
    if (m_input_sample_specification == m_output_sample_specification)
        return {};

    if (input.sample_rate() > NumericLimits<int>::max())
        return Error::from_string_literal("Input sample rate is too high");
    if (output.sample_rate() > NumericLimits<int>::max())
        return Error::from_string_literal("Output sample rate is too high");

    auto const& functions = FFmpegFunctions::bundled();
    auto input_channel_layout = TRY(FFmpegChannelLayout::from_channel_map(functions, input.channel_map()));
    auto output_channel_layout = TRY(FFmpegChannelLayout::from_channel_map(functions, output.channel_map()));
    auto remix_by_index = false;
    if (!TRY(libswresample_can_remix(input_channel_layout.layout(), output_channel_layout.layout()))) {
        input_channel_layout = TRY(remixable_channel_layout(input.channel_map()));
        output_channel_layout = TRY(remixable_channel_layout(output.channel_map()));
        remix_by_index = !TRY(libswresample_can_remix(input_channel_layout.layout(), output_channel_layout.layout()));
    }
    auto input_sample_rate = static_cast<int>(input.sample_rate());
    auto output_sample_rate = static_cast<int>(output.sample_rate());

    // A context given to swr_alloc_set_opts2() keeps the remix matrix that was set on it.
    FFmpegFunctions::bundled().swr_free(&m_context);
    auto allocation_result = FFmpegFunctions::bundled().swr_alloc_set_opts2(&m_context,
        &output_channel_layout.layout(), AVSampleFormat::AV_SAMPLE_FMT_FLTP, output_sample_rate,
        &input_channel_layout.layout(), AVSampleFormat::AV_SAMPLE_FMT_FLTP, input_sample_rate,
        0, nullptr);
    if (allocation_result < 0)
        return Error::from_string_view(av_error_code_to_string(allocation_result));

    if (remix_by_index)
        TRY(remix_by_channel_index(m_context, input.channel_count(), output.channel_count()));

    auto init_result = FFmpegFunctions::bundled().swr_init(m_context);
    if (init_result < 0)
        return Error::from_string_view(av_error_code_to_string(init_result));

    free_context.disarm();
    return {};
}

ErrorOr<int> FFmpegAudioConverter::get_maximum_output_frames(size_t input_size) const
{
    Checked<size_t> result = input_size;
    result /= m_input_sample_specification.channel_count();

    auto delay = FFmpegFunctions::bundled().swr_get_delay(m_context, m_input_sample_specification.sample_rate());
    VERIFY(delay >= 0);
    result += delay;

    if (result.has_overflow() || result.value_unchecked() > NumericLimits<int>::max())
        return Error::from_string_literal("Input is too large");

    auto rescaled = FFmpegFunctions::bundled().av_rescale_rnd(static_cast<i64>(result.value_unchecked()), m_output_sample_specification.sample_rate(), m_input_sample_specification.sample_rate(), AV_ROUND_UP);
    VERIFY(rescaled > 0);
    if (rescaled > NumericLimits<int>::max())
        return Error::from_string_literal("Input is too large");
    return static_cast<int>(rescaled);
}

ErrorOr<void> FFmpegAudioConverter::ensure_buffer_capacity(size_t frame_count, size_t channel_count)
{
    Checked<size_t> sample_count = frame_count;
    sample_count *= channel_count;
    if (sample_count.has_overflow())
        return Error::from_string_literal("Audio conversion buffer is too large");
    if (m_buffered_samples.size() < sample_count.value())
        TRY(m_buffered_samples.try_resize(sample_count.value()));
    m_buffered_frame_capacity = frame_count;
    return {};
}

Span<float> FFmpegAudioConverter::buffered_plane(size_t channel)
{
    return m_buffered_samples.span().slice(channel * m_buffered_frame_capacity, m_buffered_frame_capacity);
}

ErrorOr<void> FFmpegAudioConverter::push_block(AudioBlock const& input)
{
    VERIFY(m_buffered_frame_offset == m_buffered_frame_count);
    VERIFY(!m_end_of_stream);
    TRY(set_input_sample_specification(input.sample_specification()));

    if (m_context == nullptr) {
        TRY(ensure_buffer_capacity(input.frame_count(), input.channel_count()));
        for (size_t channel = 0; channel < input.channel_count(); channel++)
            AK::TypedTransfer<float>::copy(buffered_plane(channel).data(), input.channel_data(channel).data(), input.frame_count());
        m_buffered_sample_specification = input.sample_specification();
        m_buffered_media_time_start = input.media_time_start();
        m_buffered_frame_count = input.frame_count();
        m_buffered_frame_offset = 0;
        m_converted_media_time_end = input.media_time_end();
        return {};
    }

    VERIFY(m_input_sample_specification.is_valid());
    VERIFY(m_output_sample_specification.is_valid());

    auto output_channel_count = m_output_sample_specification.channel_count();
    auto maximum_output_frames = TRY(get_maximum_output_frames(input.sample_count()));
    TRY(ensure_buffer_capacity(static_cast<size_t>(maximum_output_frames), output_channel_count));

    // The input buffer size should already be safe to cast to int here.
    auto input_frame_count = static_cast<int>(input.frame_count());
    VERIFY(input_frame_count >= 0);

    Array<u8 const*, Audio::ChannelMap::capacity()> input_buffers;
    for (size_t channel = 0; channel < input.channel_count(); channel++)
        input_buffers[channel] = input.channel_data(channel).reinterpret<u8 const>().data();

    Array<u8*, Audio::ChannelMap::capacity()> output_buffers;
    for (size_t channel = 0; channel < output_channel_count; channel++)
        output_buffers[channel] = buffered_plane(channel).reinterpret<u8>().data();

    auto output_sample_rate = m_output_sample_specification.sample_rate();
    auto delay_in_output_frames = FFmpegFunctions::bundled().swr_get_delay(m_context, output_sample_rate);
    VERIFY(delay_in_output_frames >= 0);
    auto output_media_time_start = input.media_time_start() - AK::Duration::from_time_units(delay_in_output_frames, 1, output_sample_rate);

    auto converted_frames_result = FFmpegFunctions::bundled().swr_convert(m_context, output_buffers.data(), maximum_output_frames, input_buffers.data(), input_frame_count);
    if (converted_frames_result < 0)
        return Error::from_string_view(av_error_code_to_string(converted_frames_result));
    VERIFY(converted_frames_result <= maximum_output_frames);

    m_buffered_sample_specification = m_output_sample_specification;
    m_buffered_media_time_start = output_media_time_start;
    m_input_media_time_end = input.media_time_end();
    m_buffered_frame_count = static_cast<size_t>(converted_frames_result);
    m_buffered_frame_offset = 0;
    m_converted_media_time_end = m_buffered_media_time_start + AK::Duration::from_time_units(AK::clamp_to<i64>(m_buffered_frame_count), 1, m_buffered_sample_specification.sample_rate());
    return {};
}

DecoderErrorOr<void> FFmpegAudioConverter::retrieve_block(AudioBlock& into)
{
    auto remaining_frames = m_buffered_frame_count - m_buffered_frame_offset;
    if (remaining_frames == 0) {
        if (m_end_of_stream)
            return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "End of stream"sv);
        return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "Need more input"sv);
    }

    auto chunk_frames = min(remaining_frames, AudioBlock::max_frame_count(m_buffered_sample_specification.channel_count()));
    auto chunk_media_time_start = m_buffered_media_time_start + AK::Duration::from_time_units(AK::clamp_to<i64>(m_buffered_frame_offset), 1, m_buffered_sample_specification.sample_rate());
    into.initialize(m_buffered_sample_specification, chunk_media_time_start, chunk_frames);
    for (size_t channel = 0; channel < m_buffered_sample_specification.channel_count(); channel++)
        AK::TypedTransfer<float>::copy(into.channel_data(channel).data(), buffered_plane(channel).data() + m_buffered_frame_offset, chunk_frames);
    m_buffered_frame_offset += chunk_frames;
    return {};
}

void FFmpegAudioConverter::signal_end_of_stream()
{
    if (m_end_of_stream)
        return;
    m_end_of_stream = true;
    if (m_context == nullptr)
        return;
    VERIFY(m_buffered_frame_offset == m_buffered_frame_count);

    // swr_get_out_samples() returns an upper bound on the output of the next swr_convert() call, which FFmpeg itself
    // asserts against, so a single flush with this capacity fully drains the resampler.
    auto flush_capacity = FFmpegFunctions::bundled().swr_get_out_samples(m_context, 0);
    if (flush_capacity <= 0)
        return;
    if (ensure_buffer_capacity(static_cast<size_t>(flush_capacity), m_output_sample_specification.channel_count()).is_error()) {
        dbgln("FFmpegAudioConverter: Failed to allocate the flush buffer at the end of the stream");
        return;
    }

    Array<u8*, Audio::ChannelMap::capacity()> output_buffers;
    for (size_t channel = 0; channel < m_output_sample_specification.channel_count(); channel++)
        output_buffers[channel] = buffered_plane(channel).reinterpret<u8>().data();

    auto flushed_frames_result = FFmpegFunctions::bundled().swr_convert(m_context, output_buffers.data(), flush_capacity, nullptr, 0);
    if (flushed_frames_result <= 0) {
        if (flushed_frames_result < 0)
            dbgln("FFmpegAudioConverter: Failed to flush the resampler at the end of the stream: {}", av_error_code_to_string(flushed_frames_result));
        return;
    }
    VERIFY(flushed_frames_result <= flush_capacity);

    // The resampler outputs whole frames, which can leave part of one past the input's end.
    auto output_sample_rate = m_output_sample_specification.sample_rate();
    auto frames_until_input_end = m_input_media_time_end.to_time_units(1, output_sample_rate) - m_converted_media_time_end.to_time_units(1, output_sample_rate);
    auto flushed_frame_count = min(flushed_frames_result, AK::clamp_to<int>(frames_until_input_end));
    if (flushed_frame_count <= 0)
        return;

    m_buffered_sample_specification = m_output_sample_specification;
    m_buffered_media_time_start = m_converted_media_time_end;
    m_buffered_frame_count = static_cast<size_t>(flushed_frame_count);
    m_buffered_frame_offset = 0;
    m_converted_media_time_end = m_buffered_media_time_start + AK::Duration::from_time_units(AK::clamp_to<i64>(m_buffered_frame_count), 1, m_buffered_sample_specification.sample_rate());
}

void FFmpegAudioConverter::flush()
{
    m_buffered_frame_count = 0;
    m_buffered_frame_offset = 0;
    m_end_of_stream = false;
    if (m_context != nullptr) {
        auto result = FFmpegFunctions::bundled().swr_init(m_context);
        VERIFY(result >= 0);
    }
}

FFmpegAudioConverter::~FFmpegAudioConverter()
{
    FFmpegFunctions::bundled().swr_free(&m_context);
}

}
