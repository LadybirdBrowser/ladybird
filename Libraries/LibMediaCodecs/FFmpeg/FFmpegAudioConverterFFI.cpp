/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioConverterFFI.h>

using Media::FFmpeg::FFmpegAudioConverter;

static constexpr LadybirdMediaError NO_ERROR { .code = 0, .string_literal = { nullptr, 0 } };

static LadybirdMediaError to_ffi_error(ErrorOr<void> const& result)
{
    if (result.is_error())
        return Media::to_ffi_error(result.error());
    return NO_ERROR;
}

LadybirdMediaError ladybird_media_ffmpeg_audio_converter_create(FFmpegAudioConverter** converter)
{
    auto converter_or_error = FFmpegAudioConverter::try_create();
    if (converter_or_error.is_error())
        return Media::to_ffi_error(converter_or_error.error());
    *converter = converter_or_error.release_value().leak_ptr();
    return NO_ERROR;
}

void ladybird_media_ffmpeg_audio_converter_destroy(FFmpegAudioConverter* converter)
{
    delete converter;
}

LadybirdMediaError ladybird_media_ffmpeg_audio_converter_set_output_sample_specification(FFmpegAudioConverter* converter, Audio::SampleSpecification const* sample_specification)
{
    return to_ffi_error(converter->set_output_sample_specification(*sample_specification));
}

LadybirdMediaError ladybird_media_ffmpeg_audio_converter_push_block(FFmpegAudioConverter* converter, Media::AudioBlock const* block)
{
    return to_ffi_error(converter->push_block(*block));
}

Media::DecoderError* ladybird_media_ffmpeg_audio_converter_retrieve_block(FFmpegAudioConverter* converter, Media::AudioBlock* into)
{
    auto result = converter->retrieve_block(*into);
    if (result.is_error())
        return Media::to_ffi_decoder_error(result.release_error());
    return nullptr;
}

void ladybird_media_ffmpeg_audio_converter_signal_end_of_stream(FFmpegAudioConverter* converter)
{
    converter->signal_end_of_stream();
}

void ladybird_media_ffmpeg_audio_converter_flush(FFmpegAudioConverter* converter)
{
    converter->flush();
}
