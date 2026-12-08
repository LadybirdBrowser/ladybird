/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibMedia/Export.h>
#include <LibMedia/FFmpeg/FFmpegAudioConverter.h>
#include <LibMediaCodecs/DecoderFFI.h>

extern "C" {

MEDIA_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_create(Media::FFmpeg::FFmpegAudioConverter**);
MEDIA_API void ladybird_media_ffmpeg_audio_converter_destroy(Media::FFmpeg::FFmpegAudioConverter*);
MEDIA_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_set_output_sample_specification(Media::FFmpeg::FFmpegAudioConverter*, Audio::SampleSpecification const*);
MEDIA_API LadybirdMediaError ladybird_media_ffmpeg_audio_converter_push_block(Media::FFmpeg::FFmpegAudioConverter*, Media::AudioBlock const*);
MEDIA_API Media::DecoderError* ladybird_media_ffmpeg_audio_converter_retrieve_block(Media::FFmpeg::FFmpegAudioConverter*, Media::AudioBlock* into);
MEDIA_API void ladybird_media_ffmpeg_audio_converter_signal_end_of_stream(Media::FFmpeg::FFmpegAudioConverter*);
MEDIA_API void ladybird_media_ffmpeg_audio_converter_flush(Media::FFmpeg::FFmpegAudioConverter*);
}
