/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/SharedMemoryValue.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <LibAudio/SampleSpecification.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/AudioDecoderRegistry.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoBitstreamMetadata.h>
#include <LibMediaCodecs/VideoDecoderRegistry.h>
#include <LibMediaCodecs/VideoFramePool.h>

// The decoders as Rust calls them. Libraries/LibMediaCodecs/Rust/src/ffi.rs declares the same structures and functions.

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

struct LadybirdMediaDecoderCapabilities {
    bool smooth { false };
    bool power_efficient { false };
};

// A Media::VideoBitstreamMetadata, whose coding-independent code points are left unspecified.
struct LadybirdMediaBitstreamMetadata {
    bool has_mastering_display_color_volume { false };
    bool has_content_light_level_information { false };
    bool has_maximum_scene_luminance { false };
    bool has_declared_alpha_type { false };
    Gfx::AlphaType declared_alpha_type { Gfx::AlphaType::Premultiplied };
    Gfx::AlphaType alpha_type_of_configuration { Gfx::AlphaType::Unpremultiplied };
    Media::MasteringDisplayColorVolume mastering_display_color_volume;
    Media::ContentLightLevelInformation content_light_level_information;
    float maximum_scene_luminance { 0 };
};

struct LadybirdMediaCodedFrame {
    LadybirdMediaDuration presentation_timestamp;
    LadybirdMediaDuration decode_timestamp;
    LadybirdMediaDuration duration;
    LadybirdMediaDuration leading_discard;
    LadybirdMediaDuration trailing_discard;
    LadybirdMediaBytes data {};
    LadybirdMediaBytes new_codec_configuration {};
    // Empty for a frame that has none.
    LadybirdMediaBytes alpha_data {};
    // Zero for a frame that has none.
    float maximum_scene_luminance { 0 };
    Media::CodecID codec_id { Media::CodecID::Unknown };
    Media::FrameFlags flags { Media::FrameFlags::None };
    bool has_new_codec_configuration { false };
    LadybirdMediaBitstreamMetadata bitstream_metadata {};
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

// The surface that a frame was decoded into, borrowed from the frame's storage as its shared memory would be. Only the
// fields of this platform's kind of surface are set.
struct LadybirdMediaVideoSurface {
    u64 id;
    // An IOSurfaceRef.
    void* io_surface;
    // The NT handle that a Direct3D 12 texture is shared through.
    intptr_t shared_texture_handle;
    // The size of a dma-buf's image or of a shared texture.
    i32 width;
    i32 height;
    u64 modifier;
    u32 drm_format;
    u32 object_count;
    // The file descriptors of a dma-buf's objects.
    i32 objects[4];
    u32 plane_count;
    LadybirdMediaDmaBufPlane planes[4];
    // The bit depth of a shared texture.
    u8 bit_depth;
};

// A decoded frame whose pixels are in a slot of the decoder's frame pool, or in a surface.
struct LadybirdMediaVideoFrame {
    LadybirdMediaDuration timestamp;
    LadybirdMediaDuration duration;
    u32 width { 0 };
    u32 height { 0 };
    LadybirdMediaColorMetadata color_metadata;
    u8 bit_depth { 0 };
    bool subsampling_x { false };
    bool subsampling_y { false };
    bool has_alpha_type { false };
    Gfx::AlphaType alpha_type { Gfx::AlphaType::Premultiplied };
    // The slot's shared memory, which is a file descriptor, or a HANDLE on Windows. It and the mapping are borrowed
    // from the storage, and are valid until the storage is released.
    intptr_t shared_memory { -1 };
    u8 const* pixels { nullptr };
    size_t pixels_size { 0 };
    // One reference, which ladybird_media_video_frame_storage_release() gives back.
    Media::VideoFrameStorage const* storage { nullptr };
    bool has_surface { false };
    LadybirdMediaVideoSurface surface {};
};

// The context is destroyed once the decoder and the frames it made can no longer call the callback, on whichever
// thread that happens. A null function clears the callback, and its context is not destroyed.
struct LadybirdMediaStorageFreedCallback {
    void* context { nullptr };
    void (*call)(void* context) { nullptr };
    void (*destroy_context)(void* context) { nullptr };
};

struct LadybirdMediaDecodeCompletedCallback {
    void* context { nullptr };
    void (*call)(void* context, Media::DecodeCompletion) { nullptr };
    void (*destroy_context)(void* context) { nullptr };
};

// A slot of a frame pool, for a decoder that is written in Rust to fill. The shared memory and the bytes are borrowed
// from the storage, as those of a decoded frame are.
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

// The codec is a ParsedCodec as it is encoded for IPC. Returns whether the decoder can decode it.
MEDIACODECS_API bool ladybird_media_video_decoder_registration_capabilities(Media::VideoDecoderRegistration const*, LadybirdMediaBytes encoded_codec, LadybirdMediaDecoderCapabilities*);
// Returns null and sets the decoder, or returns an error for ladybird_media_decoder_error_consume().
MEDIACODECS_API Media::DecoderError* ladybird_media_video_decoder_registration_create(Media::VideoDecoderRegistration const*, Media::CodecID, LadybirdMediaBytes codec_initialization_data, Media::VideoDecoder**);

MEDIACODECS_API void ladybird_media_video_decoder_destroy(Media::VideoDecoder*);
// Whether the decoder is to be given H.265 frames whose video parameter sets declare the base layer alone.
MEDIACODECS_API bool ladybird_media_video_decoder_restricts_to_base_layer(Media::VideoDecoder const*);
MEDIACODECS_API void ladybird_media_video_decoder_set_storage_freed_callback(Media::VideoDecoder*, LadybirdMediaStorageFreedCallback);
MEDIACODECS_API void ladybird_media_video_decoder_set_decode_completed_callback(Media::VideoDecoder*, LadybirdMediaDecodeCompletedCallback);
MEDIACODECS_API bool ladybird_media_video_decoder_has_any_decode_in_progress(Media::VideoDecoder const*);
MEDIACODECS_API Media::DecoderError* ladybird_media_video_decoder_receive_coded_data(Media::VideoDecoder*, LadybirdMediaCodedFrame const*, Media::DecodeIntent);
MEDIACODECS_API void ladybird_media_video_decoder_signal_end_of_stream(Media::VideoDecoder*);
// The target is ignored unless there is one.
MEDIACODECS_API Media::DecoderError* ladybird_media_video_decoder_take_next_output(Media::VideoDecoder*, LadybirdMediaColorMetadata const* container_color_metadata, bool has_target, LadybirdMediaDuration target, LadybirdMediaVideoFrame*);
MEDIACODECS_API void ladybird_media_video_decoder_flush(Media::VideoDecoder*);
MEDIACODECS_API void ladybird_media_video_decoder_name(Media::VideoDecoder const*, void* context, LadybirdMediaReceiveBytes receive_name);

// May be called on any thread.
MEDIACODECS_API void ladybird_media_video_frame_storage_release(Media::VideoFrameStorage const*);

// Returns one reference to a new pool, or null.
MEDIACODECS_API Media::VideoFramePool* ladybird_media_video_frame_pool_create(size_t byte_budget);
// May be called on any thread.
MEDIACODECS_API void ladybird_media_video_frame_pool_release(Media::VideoFramePool const*);
MEDIACODECS_API void ladybird_media_video_frame_pool_set_slot_freed_callback(Media::VideoFramePool*, LadybirdMediaStorageFreedCallback);
// Returns whether it acquired a slot, which it then describes.
MEDIACODECS_API bool ladybird_media_video_frame_pool_try_acquire(Media::VideoFramePool*, size_t byte_count, LadybirdMediaVideoFramePoolSlot*);
MEDIACODECS_API void ladybird_media_video_frame_pool_shed_storage(Media::VideoFramePool*);

MEDIACODECS_API bool ladybird_media_audio_decoder_registration_capabilities(Media::AudioDecoderRegistration const*, LadybirdMediaBytes encoded_codec, LadybirdMediaDecoderCapabilities*);
MEDIACODECS_API Media::DecoderError* ladybird_media_audio_decoder_registration_create(Media::AudioDecoderRegistration const*, Media::CodecID, Audio::SampleSpecification const*, LadybirdMediaBytes codec_initialization_data, Media::AudioDecoder**);

MEDIACODECS_API void ladybird_media_audio_decoder_destroy(Media::AudioDecoder*);
MEDIACODECS_API Media::DecoderError* ladybird_media_audio_decoder_receive_coded_data(Media::AudioDecoder*, LadybirdMediaCodedFrame const*);
MEDIACODECS_API void ladybird_media_audio_decoder_signal_end_of_stream(Media::AudioDecoder*);
MEDIACODECS_API Media::DecoderError* ladybird_media_audio_decoder_write_next_block(Media::AudioDecoder*, Media::AudioBlock*);
MEDIACODECS_API void ladybird_media_audio_decoder_flush(Media::AudioDecoder*);
MEDIACODECS_API void ladybird_media_audio_decoder_name(Media::AudioDecoder const*, void* context, LadybirdMediaReceiveBytes receive_name);
}

namespace Media {

// For the C functions that other libraries define over their own decoders.
MEDIACODECS_API LadybirdMediaError to_ffi_error(Error const&);
MEDIACODECS_API DecoderError* to_ffi_decoder_error(DecoderError&&);

MEDIACODECS_API ColorMetadata color_metadata_from_ffi(LadybirdMediaColorMetadata const&);
MEDIACODECS_API VideoBitstreamMetadata bitstream_metadata_from_ffi(LadybirdMediaBitstreamMetadata const&);
MEDIACODECS_API LadybirdMediaColorMetadata color_metadata_to_ffi(ColorMetadata const&);

}
