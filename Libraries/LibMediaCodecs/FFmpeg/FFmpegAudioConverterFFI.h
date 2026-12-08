/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioConverter.h>

extern "C" {

MEDIACODECS_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_create(Media::FFmpeg::FFmpegAudioConverter**);
MEDIACODECS_API void ladybird_media_ffmpeg_audio_converter_destroy(Media::FFmpeg::FFmpegAudioConverter*);
MEDIACODECS_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_set_output_sample_specification(Media::FFmpeg::FFmpegAudioConverter*, Audio::SampleSpecification const*);
MEDIACODECS_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_push_block(Media::FFmpeg::FFmpegAudioConverter*, Media::AudioBlock const*);
MEDIACODECS_API Media::DecoderError* ladybird_media_ffmpeg_audio_converter_retrieve_block(Media::FFmpeg::FFmpegAudioConverter*, Media::AudioBlock* into);
MEDIACODECS_API void ladybird_media_ffmpeg_audio_converter_signal_end_of_stream(Media::FFmpeg::FFmpegAudioConverter*);
MEDIACODECS_API void ladybird_media_ffmpeg_audio_converter_flush(Media::FFmpeg::FFmpegAudioConverter*);
}
