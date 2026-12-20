/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/SharedMemoryValue.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/Color/ColorMetadata.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoFramePool.h>

namespace Media::FFmpeg {

class FFmpegAudioEncoder;
class FFmpegVideoEncoder;

}

// What Rust calls in LibMediaCodecs. Libraries/LibMediaCodecs/Rust/src/ffi.rs declares the same structures and functions.

extern "C" {

// Bytes that are only read during the call they are passed to.
struct LadybirdMediaBytes {
    u8 const* data;
    size_t size;
};

using LadybirdMediaDuration = AK::SharedMemoryCodec<AK::Duration>::Representation;

using LadybirdMediaReceiveBytes = void (*)(void* context, u8 const* data, size_t size);

// An AK::Error. No error has a code of zero and no string literal, and a string literal lives as long as the process.
struct LadybirdMediaError {
    i32 code;
    LadybirdMediaBytes string_literal;
};

struct LadybirdMediaColorMetadata {
    u8 color_primaries { 0 };
    u8 transfer_characteristics { 0 };
    u8 matrix_coefficients { 0 };
    u8 video_full_range_flag { 0 };
    bool has_mastering_display_color_volume { false };
    bool has_content_light_level_information { false };
    bool has_maximum_scene_luminance { false };
    Media::MasteringDisplayColorVolume mastering_display_color_volume;
    Media::ContentLightLevelInformation content_light_level_information;
    float maximum_scene_luminance { 0 };
};

struct LadybirdMediaDmaBufPlane {
    u32 object_index;
    u32 offset;
    u32 pitch;
};

// The context is destroyed once the pool and its slots can no longer call the callback, on whichever thread that
// happens. A null function clears the callback, and its context is not destroyed.
struct LadybirdMediaStorageFreedCallback {
    void* context { nullptr };
    void (*call)(void* context) { nullptr };
    void (*destroy_context)(void* context) { nullptr };
};

// A slot of a frame pool, for a decoder that is written in Rust to fill. The shared memory and the bytes are borrowed
// from the storage.
struct LadybirdMediaVideoFramePoolSlot {
    intptr_t shared_memory { -1 };
    u8* bytes { nullptr };
    size_t size { 0 };
    Media::VideoFrameStorage const* storage { nullptr };
};

// Media::FFmpeg::load_bundled_ffmpeg(), which a process that hosts FFmpeg's decoders calls before it creates one.
MEDIACODECS_API LadybirdMediaError ladybird_media_load_bundled_ffmpeg();

// Gives the description to the function, destroys the error, and returns its category.
MEDIACODECS_API Media::DecoderErrorCategory ladybird_media_decoder_error_consume(Media::DecoderError*, void* context, LadybirdMediaReceiveBytes receive_description);

// May be called on any thread.
MEDIACODECS_API void ladybird_media_video_frame_storage_release(Media::VideoFrameStorage const*);

// Returns one reference to a new pool, or null.
MEDIACODECS_API Media::VideoFramePool* ladybird_media_video_frame_pool_create(size_t byte_budget, u32 max_slot_count);
// May be called on any thread.
MEDIACODECS_API void ladybird_media_video_frame_pool_release(Media::VideoFramePool const*);
MEDIACODECS_API void ladybird_media_video_frame_pool_set_slot_freed_callback(Media::VideoFramePool*, LadybirdMediaStorageFreedCallback);
// Returns whether it acquired a slot, which it then describes.
MEDIACODECS_API bool ladybird_media_video_frame_pool_try_acquire(Media::VideoFramePool*, size_t byte_count, LadybirdMediaVideoFramePoolSlot*);
MEDIACODECS_API void ladybird_media_video_frame_pool_shed_storage(Media::VideoFramePool*);
MEDIACODECS_API u32 ladybird_media_video_frame_pool_held_slot_count(Media::VideoFramePool const*);
MEDIACODECS_API bool ladybird_media_write_bgra_as_i420(i32 width, i32 height, u8 const* pixels, size_t byte_count, size_t pitch, u8* slot, size_t slot_size);

MEDIACODECS_API Media::DecoderError* ladybird_media_audio_encoder_create(Media::CodecID, Audio::SampleSpecification const*, int bitrate, Media::FFmpeg::FFmpegAudioEncoder**, int* frame_size);
MEDIACODECS_API Media::DecoderError* ladybird_media_audio_encoder_encode(Media::FFmpeg::FFmpegAudioEncoder*, Media::AudioBlock const*, void* context, void (*receive_packet)(void*, LadybirdMediaBytes));
MEDIACODECS_API void ladybird_media_audio_encoder_destroy(Media::FFmpeg::FFmpegAudioEncoder*);

MEDIACODECS_API Media::DecoderError* ladybird_media_video_encoder_create(Media::CodecID, u32 width, u32 height, int bitrate, Media::FFmpeg::FFmpegVideoEncoder**);
MEDIACODECS_API Media::DecoderError* ladybird_media_video_encoder_load_picture(Media::FFmpeg::FFmpegVideoEncoder*, i32 width, i32 height, u8 bit_depth, bool subsampled_x, bool subsampled_y, u8 const* planes, size_t size);
// Calls receive_frame only if the encoder produced a frame.
MEDIACODECS_API Media::DecoderError* ladybird_media_video_encoder_encode(Media::FFmpeg::FFmpegVideoEncoder*, LadybirdMediaDuration, bool as_keyframe, void* context, void (*receive_frame)(void*, bool is_keyframe, LadybirdMediaBytes));
MEDIACODECS_API void ladybird_media_video_encoder_destroy(Media::FFmpeg::FFmpegVideoEncoder*);
}

namespace Media {

// For the C functions that other libraries define over their own decoders.
MEDIACODECS_API LadybirdMediaError to_ffi_error(Error const&);
MEDIACODECS_API DecoderError* to_ffi_decoder_error(DecoderError&&);

MEDIACODECS_API ColorMetadata color_metadata_from_ffi(LadybirdMediaColorMetadata const&);
MEDIACODECS_API LadybirdMediaColorMetadata color_metadata_to_ffi(ColorMetadata const&);

}
