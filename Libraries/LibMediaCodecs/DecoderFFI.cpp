/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ForeignCallbackContext.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>

static_assert(sizeof(LadybirdMediaBytes) == 16);
static_assert(sizeof(LadybirdMediaDuration) == 16);
static_assert(sizeof(LadybirdMediaError) == 24);
static_assert(sizeof(LadybirdMediaBitstreamMetadata) == 56);
static_assert(offsetof(LadybirdMediaBitstreamMetadata, declared_alpha_type) == 4);
static_assert(offsetof(LadybirdMediaBitstreamMetadata, alpha_type_of_configuration) == 5);
static_assert(offsetof(LadybirdMediaBitstreamMetadata, mastering_display_color_volume) == 8);
static_assert(offsetof(LadybirdMediaBitstreamMetadata, content_light_level_information) == 48);
static_assert(offsetof(LadybirdMediaBitstreamMetadata, maximum_scene_luminance) == 52);
static_assert(sizeof(LadybirdMediaCodedFrame) == 192);
static_assert(offsetof(LadybirdMediaCodedFrame, data) == 80);
static_assert(offsetof(LadybirdMediaCodedFrame, maximum_scene_luminance) == 128);
static_assert(offsetof(LadybirdMediaCodedFrame, has_new_codec_configuration) == 134);
static_assert(offsetof(LadybirdMediaCodedFrame, bitstream_metadata) == 136);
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

VideoBitstreamMetadata bitstream_metadata_from_ffi(LadybirdMediaBitstreamMetadata const& ffi_metadata)
{
    VideoBitstreamMetadata metadata;
    if (ffi_metadata.has_mastering_display_color_volume)
        metadata.high_dynamic_range_metadata.mastering_display_color_volume = ffi_metadata.mastering_display_color_volume;
    if (ffi_metadata.has_content_light_level_information)
        metadata.high_dynamic_range_metadata.content_light_level_information = ffi_metadata.content_light_level_information;
    if (ffi_metadata.has_maximum_scene_luminance)
        metadata.high_dynamic_range_metadata.maximum_scene_luminance = ffi_metadata.maximum_scene_luminance;
    if (ffi_metadata.has_declared_alpha_type)
        metadata.declared_alpha_type = ffi_metadata.declared_alpha_type;
    metadata.alpha_type_of_configuration = ffi_metadata.alpha_type_of_configuration;
    return metadata;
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

VideoFramePool* ladybird_media_video_frame_pool_create(size_t byte_budget)
{
    auto pool = VideoFramePool::create(byte_budget);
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
