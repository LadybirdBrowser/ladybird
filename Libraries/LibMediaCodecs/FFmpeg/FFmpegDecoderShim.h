/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibAudio/ChannelMap.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibMediaCodecs/Color/CodingIndependentCodePoints.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/FFmpeg/FFmpegForward.h>

namespace Media::FFmpeg {

class FFmpegDecoderSession;
class SystemFFmpeg;

}

// Decoding through FFmpeg, with FFmpeg's structs, constants and loaded libraries kept on this side.
// Libraries/LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_decoder_shim.rs declares the same structures and functions.

extern "C" {

enum class LadybirdMediaFFmpegStatus : u8 {
    Success,
    // AVERROR(EAGAIN).
    TryAgain,
    // AVERROR_EOF.
    EndOfFile,
    // AVERROR(EINVAL).
    InvalidArgument,
    // AVERROR(ENOMEM).
    OutOfMemory,
    // Any other FFmpeg error.
    OtherError,
    DecoderNotFound,
    CodecContextAllocationFailed,
    CodecOpenFailed,
    // A step of the shim failed, for the reason given by its category and message.
    Failed,
};

struct LadybirdMediaFFmpegResult {
    LadybirdMediaFFmpegStatus status;
    Media::DecoderErrorCategory category;
    // The FFmpeg error code of a status that stands for one.
    i32 error_code;
    // A string literal.
    LadybirdMediaBytes message;
};

struct LadybirdMediaFFmpegDecoderOptions {
    u32 thread_count;
    // Slice threading only, and AV_CODEC_FLAG_LOW_DELAY.
    bool decodes_with_low_delay;
    bool limits_pixel_count;
    i64 max_pixel_count;
    bool sets_sample_rate;
    u32 sample_rate;
    // Null unless a channel map is set. It is only read during the call.
    Audio::ChannelMap const* channel_map;
};

struct LadybirdMediaFFmpegPacket {
    LadybirdMediaBytes data;
    i64 presentation_timestamp;
    bool has_decode_timestamp;
    i64 decode_timestamp;
    // Attached to the packet as new extradata when it is not empty.
    LadybirdMediaBytes new_extradata;
};

enum class LadybirdMediaFFmpegPixelFormat : u8 {
    Unsupported,
    YUV420P,
    YUV422P,
    YUV444P,
    YUVJ420P,
    YUVJ422P,
    YUVJ444P,
    GBRP,
    GRAY8,
    YUVA420P,
    YUVA422P,
    YUVA444P,
    YUV420P10,
    YUV422P10,
    YUV444P10,
    GBRP10,
    GRAY10,
    YUVA420P10,
    YUVA422P10,
    YUVA444P10,
    YUV420P12,
    YUV422P12,
    YUV444P12,
    GBRP12,
    GRAY12,
    YUVA422P12,
    YUVA444P12,
};

// The frame last received, which stays valid until the next call that receives, flushes or releases a frame.
struct LadybirdMediaFFmpegVideoFrame {
    u8 const* plane_data[4];
    i32 plane_line_sizes[4];
    i32 width;
    i32 height;
    i64 presentation_timestamp;
    // FFmpeg's number for the pixel format, for messages about one that is unsupported.
    i32 ffmpeg_pixel_format;
    LadybirdMediaFFmpegPixelFormat pixel_format;
    // What the codec context says of the stream, as H.273 code points.
    Media::ColorPrimaries color_primaries;
    Media::TransferCharacteristics transfer_characteristics;
    Media::MatrixCoefficients matrix_coefficients;
    Media::VideoFullRangeFlag video_full_range_flag;
};

enum class LadybirdMediaFFmpegSampleFormat : u8 {
    Unsupported,
    U8,
    S16,
    S32,
    Float,
    Double,
    S64,
};

// The frame last received, which stays valid until the next call that receives, flushes or releases a frame.
struct LadybirdMediaFFmpegAudioFrame {
    // One plane per channel when the format is planar, and one plane of interleaved frames otherwise.
    u8 const* const* planes;
    i32 first_plane_line_size;
    i32 frame_count;
    i64 presentation_timestamp;
    // The planar format with samples of the same type.
    LadybirdMediaFFmpegSampleFormat sample_format;
    bool is_planar;
};

// The bundled FFmpeg, which must have been loaded.
MEDIACODECS_API Media::FFmpeg::FFmpegFunctions const* ladybird_media_ffmpeg_bundled_library();
// The libavcodec that SystemFFmpeg loaded, or null.
MEDIACODECS_API Media::FFmpeg::FFmpegFunctions const* ladybird_media_ffmpeg_system_library();
MEDIACODECS_API bool ladybird_media_ffmpeg_library_is_bundled(Media::FFmpeg::FFmpegFunctions const*);
// The version of libavcodec, with its major in the bits above the lowest 16.
MEDIACODECS_API u32 ladybird_media_ffmpeg_library_version(Media::FFmpeg::FFmpegFunctions const*);
MEDIACODECS_API bool ladybird_media_ffmpeg_library_has_decoder(Media::FFmpeg::FFmpegFunctions const*, Media::CodecID);
MEDIACODECS_API bool ladybird_media_ffmpeg_decodes_h265_alpha_layers();

MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_create(Media::FFmpeg::FFmpegFunctions const*, Media::CodecID, LadybirdMediaBytes extradata, LadybirdMediaFFmpegDecoderOptions const*, Media::FFmpeg::FFmpegDecoderSession**);
MEDIACODECS_API void ladybird_media_ffmpeg_decoder_destroy(Media::FFmpeg::FFmpegDecoderSession*);
MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_send_packet(Media::FFmpeg::FFmpegDecoderSession*, LadybirdMediaFFmpegPacket const*);
MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_send_end_of_stream(Media::FFmpeg::FFmpegDecoderSession*);
MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_receive_frame(Media::FFmpeg::FFmpegDecoderSession*);
MEDIACODECS_API void ladybird_media_ffmpeg_decoder_video_frame(Media::FFmpeg::FFmpegDecoderSession const*, LadybirdMediaFFmpegVideoFrame*);
MEDIACODECS_API void ladybird_media_ffmpeg_decoder_audio_frame(Media::FFmpeg::FFmpegDecoderSession const*, LadybirdMediaFFmpegAudioFrame*);
// Gives the sample rate even when the channel layout has no channel map.
MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_decoder_audio_frame_specification(Media::FFmpeg::FFmpegDecoderSession const*, i64* sample_rate, Audio::ChannelMap*);
MEDIACODECS_API u32 ladybird_media_ffmpeg_decoder_audio_frame_plane_count_up_to(Media::FFmpeg::FFmpegDecoderSession const*, u32 maximum_plane_count);
MEDIACODECS_API void ladybird_media_ffmpeg_decoder_flush(Media::FFmpeg::FFmpegDecoderSession*);
MEDIACODECS_API void ladybird_media_ffmpeg_decoder_release_frame(Media::FFmpeg::FFmpegDecoderSession*);

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
// For tests, which run against libraries that the process does not load on its own.
MEDIACODECS_API void ladybird_media_ffmpeg_load_system_library();
MEDIACODECS_API LadybirdMediaFFmpegResult ladybird_media_ffmpeg_library_load_from_path(LadybirdMediaBytes path, Media::FFmpeg::SystemFFmpeg**);
MEDIACODECS_API Media::FFmpeg::FFmpegFunctions const* ladybird_media_ffmpeg_loaded_library_functions(Media::FFmpeg::SystemFFmpeg const*);
MEDIACODECS_API void ladybird_media_ffmpeg_loaded_library_destroy(Media::FFmpeg::SystemFFmpeg*);
#endif
}
