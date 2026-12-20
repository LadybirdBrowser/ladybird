/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ForeignCallbackContext.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioEncoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoEncoder.h>
#include <LibMediaCodecs/I420Conversion.h>

static_assert(sizeof(LadybirdMediaBytes) == 16);
static_assert(sizeof(LadybirdMediaDuration) == 16);
static_assert(sizeof(LadybirdMediaError) == 24);
static_assert(sizeof(Media::MasteringDisplayColorVolume) == 10 * sizeof(float));
static_assert(sizeof(Media::ContentLightLevelInformation) == 2 * sizeof(u16));
static_assert(sizeof(LadybirdMediaColorMetadata) == 56);
static_assert(offsetof(LadybirdMediaColorMetadata, mastering_display_color_volume) == 8);
static_assert(offsetof(LadybirdMediaColorMetadata, content_light_level_information) == 48);
static_assert(offsetof(LadybirdMediaColorMetadata, maximum_scene_luminance) == 52);
static_assert(sizeof(LadybirdMediaVideoFramePoolSlot) == 32);

namespace Media {

namespace {

intptr_t shared_memory_of(Core::AnonymousBuffer const& buffer)
{
    // A frame held in a surface has no buffer.
    if (!buffer.is_valid())
        return -1;
#if defined(AK_OS_WINDOWS)
    return reinterpret_cast<intptr_t>(buffer.handle().native());
#else
    return buffer.fd();
#endif
}

}

ColorMetadata color_metadata_from_ffi(LadybirdMediaColorMetadata const& ffi_metadata)
{
    ColorMetadata metadata;
    metadata.cicp = {
        color_primaries_from_code_point(ffi_metadata.color_primaries),
        transfer_characteristics_from_code_point(ffi_metadata.transfer_characteristics),
        matrix_coefficients_from_code_point(ffi_metadata.matrix_coefficients),
        video_full_range_flag_from_code_point(ffi_metadata.video_full_range_flag),
    };
    if (ffi_metadata.has_mastering_display_color_volume)
        metadata.mastering_display_color_volume = ffi_metadata.mastering_display_color_volume;
    if (ffi_metadata.has_content_light_level_information)
        metadata.content_light_level_information = ffi_metadata.content_light_level_information;
    if (ffi_metadata.has_maximum_scene_luminance)
        metadata.maximum_scene_luminance = ffi_metadata.maximum_scene_luminance;
    return metadata;
}

LadybirdMediaColorMetadata color_metadata_to_ffi(ColorMetadata const& metadata)
{
    return {
        .color_primaries = to_underlying(metadata.cicp.color_primaries()),
        .transfer_characteristics = to_underlying(metadata.cicp.transfer_characteristics()),
        .matrix_coefficients = to_underlying(metadata.cicp.matrix_coefficients()),
        .video_full_range_flag = to_underlying(metadata.cicp.video_full_range_flag()),
        .has_mastering_display_color_volume = metadata.mastering_display_color_volume.has_value(),
        .has_content_light_level_information = metadata.content_light_level_information.has_value(),
        .has_maximum_scene_luminance = metadata.maximum_scene_luminance.has_value(),
        .mastering_display_color_volume = metadata.mastering_display_color_volume.value_or({}),
        .content_light_level_information = metadata.content_light_level_information.value_or({}),
        .maximum_scene_luminance = metadata.maximum_scene_luminance.value_or(0),
    };
}

LadybirdMediaError to_ffi_error(Error const& error)
{
    if (error.is_errno())
        return { .code = error.code(), .string_literal = { nullptr, 0 } };
    auto string_literal = error.string_literal();
    if (string_literal.is_empty())
        string_literal = "Unknown error"sv;
    return { .code = 0, .string_literal = { reinterpret_cast<u8 const*>(string_literal.characters_without_null_termination()), string_literal.length() } };
}

DecoderError* to_ffi_decoder_error(DecoderError&& error)
{
    return new DecoderError(move(error));
}

}

using namespace Media;

LadybirdMediaError ladybird_media_load_bundled_ffmpeg()
{
    auto result = FFmpeg::load_bundled_ffmpeg();
    if (result.is_error())
        return to_ffi_error(result.error());
    return { .code = 0, .string_literal = { nullptr, 0 } };
}

DecoderErrorCategory ladybird_media_decoder_error_consume(DecoderError* error, void* context, LadybirdMediaReceiveBytes receive_description)
{
    auto category = error->category();
    auto description = error->description();
    receive_description(context, reinterpret_cast<u8 const*>(description.characters_without_null_termination()), description.length());
    delete error;
    return category;
}

void ladybird_media_video_frame_storage_release(VideoFrameStorage const* storage)
{
    storage->unref();
}

VideoFramePool* ladybird_media_video_frame_pool_create(size_t byte_budget, u32 max_slot_count)
{
    auto pool = VideoFramePool::create(byte_budget, max_slot_count);
    if (pool.is_error())
        return nullptr;
    return &pool.release_value().leak_ref();
}

void ladybird_media_video_frame_pool_release(VideoFramePool const* pool)
{
    pool->unref();
}

void ladybird_media_video_frame_pool_set_slot_freed_callback(VideoFramePool* pool, LadybirdMediaStorageFreedCallback callback)
{
    if (!callback.call) {
        pool->set_slot_freed_callback(nullptr);
        return;
    }
    pool->set_slot_freed_callback([context = Core::ForeignCallbackContext { callback.context, callback.destroy_context }, call = callback.call] {
        call(context.context());
    });
}

bool ladybird_media_video_frame_pool_try_acquire(VideoFramePool* pool, size_t byte_count, LadybirdMediaVideoFramePoolSlot* slot)
{
    auto acquired_slot = pool->try_acquire(byte_count);
    if (!acquired_slot.has_value())
        return false;
    *slot = {
        .shared_memory = shared_memory_of(acquired_slot.value().storage->pixel_buffer()),
        .bytes = acquired_slot.value().bytes.data(),
        .size = acquired_slot.value().bytes.size(),
        .storage = &acquired_slot.value().storage.leak_ref(),
    };
    return true;
}

void ladybird_media_video_frame_pool_shed_storage(VideoFramePool* pool)
{
    pool->shed_storage();
}

u32 ladybird_media_video_frame_pool_held_slot_count(VideoFramePool const* pool)
{
    return pool->held_slot_count();
}

bool ladybird_media_write_bgra_as_i420(i32 width, i32 height, u8 const* pixels, size_t byte_count, size_t pitch, u8* slot, size_t slot_size)
{
    auto planes = yuv_data_in_slot({ slot, slot_size }, { width, height }, 8, Subsampling::yuv420(), SRGB_AS_BT601_LIMITED_RANGE);
    if (planes.is_error())
        return false;
    return !write_bgra_as_i420({ pixels, byte_count }, pitch, planes.value()).is_error();
}

DecoderError* ladybird_media_audio_encoder_create(CodecID codec_id, Audio::SampleSpecification const* specification, int bitrate, FFmpeg::FFmpegAudioEncoder** encoder, int* frame_size)
{
    auto result = FFmpeg::FFmpegAudioEncoder::try_create(codec_id, *specification, bitrate);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    *encoder = result.release_value().leak_ptr();
    *frame_size = (*encoder)->frame_size();
    return nullptr;
}

DecoderError* ladybird_media_audio_encoder_encode(FFmpeg::FFmpegAudioEncoder* encoder, AudioBlock const* block, void* context, void (*receive_packet)(void*, LadybirdMediaBytes))
{
    auto result = encoder->receive_pcm_data(block->media_time_start(), *block);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    for (;;) {
        FFmpeg::FFmpegAudioEncoder::Packet packet;
        auto received = encoder->write_next_packet(packet);
        if (received.is_error())
            return to_ffi_decoder_error(received.release_error());
        if (!received.value())
            return nullptr;
        receive_packet(context, { packet.data.data(), packet.data.size() });
    }
}

void ladybird_media_audio_encoder_destroy(FFmpeg::FFmpegAudioEncoder* encoder)
{
    delete encoder;
}

DecoderError* ladybird_media_video_encoder_create(CodecID codec_id, u32 width, u32 height, int bitrate, FFmpeg::FFmpegVideoEncoder** encoder)
{
    auto result = FFmpeg::FFmpegVideoEncoder::try_create(codec_id, width, height, bitrate);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    *encoder = result.release_value().leak_ptr();
    return nullptr;
}

DecoderError* ladybird_media_video_encoder_load_picture(FFmpeg::FFmpegVideoEncoder* encoder, i32 width, i32 height, u8 bit_depth, bool subsampled_x, bool subsampled_y, u8 const* planes, size_t size)
{
    VideoFrameMetadata metadata;
    metadata.size = { width, height };
    metadata.bit_depth = bit_depth;
    metadata.subsampling = { subsampled_x, subsampled_y };
    auto result = encoder->load_picture(metadata, { planes, size });
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    return nullptr;
}

DecoderError* ladybird_media_video_encoder_encode(FFmpeg::FFmpegVideoEncoder* encoder, LadybirdMediaDuration timestamp, bool as_keyframe, void* context, void (*receive_frame)(void*, bool, LadybirdMediaBytes))
{
    auto result = encoder->encode_loaded_picture(AK::SharedMemoryCodec<AK::Duration>::decode(timestamp).value(), as_keyframe);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    if (auto frame = result.release_value(); frame.has_value())
        receive_frame(context, frame->is_keyframe, { frame->data.data(), frame->data.size() });
    return nullptr;
}

void ladybird_media_video_encoder_destroy(FFmpeg::FFmpegVideoEncoder* encoder)
{
    delete encoder;
}
