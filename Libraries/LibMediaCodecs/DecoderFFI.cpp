/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibCore/ForeignCallbackContext.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/VideoFrame.h>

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
static_assert(sizeof(LadybirdMediaVideoSurface) == 120);
static_assert(offsetof(LadybirdMediaVideoSurface, width) == 24);
static_assert(offsetof(LadybirdMediaVideoSurface, objects) == 48);
static_assert(offsetof(LadybirdMediaVideoSurface, planes) == 68);
static_assert(offsetof(LadybirdMediaVideoSurface, bit_depth) == 116);
static_assert(sizeof(LadybirdMediaVideoFrame) == 264);
static_assert(offsetof(LadybirdMediaVideoFrame, color_metadata) == 40);
static_assert(offsetof(LadybirdMediaVideoFrame, bit_depth) == 96);
static_assert(offsetof(LadybirdMediaVideoFrame, shared_memory) == 104);
static_assert(offsetof(LadybirdMediaVideoFrame, storage) == 128);
static_assert(offsetof(LadybirdMediaVideoFrame, surface) == 144);
static_assert(sizeof(LadybirdMediaVideoFramePoolSlot) == 32);

namespace Media {

namespace {

ReadonlyBytes to_bytes(LadybirdMediaBytes bytes)
{
    return { bytes.data, bytes.size };
}

AK::Duration to_duration(LadybirdMediaDuration duration)
{
    return AK::SharedMemoryCodec<AK::Duration>::decode(duration).value();
}

ErrorOr<ParsedCodec> decode_parsed_codec(LadybirdMediaBytes encoded_codec)
{
    FixedMemoryStream stream { to_bytes(encoded_codec) };
    Queue<IPC::Attachment> attachments;
    IPC::Decoder decoder { stream, attachments };
    return decoder.decode<ParsedCodec>();
}

bool write_capabilities(Optional<DecoderCapabilities> const& capabilities, LadybirdMediaDecoderCapabilities* ffi_capabilities)
{
    if (!capabilities.has_value())
        return false;
    *ffi_capabilities = { .smooth = capabilities.value().smooth, .power_efficient = capabilities.value().power_efficient };
    return true;
}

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

LadybirdMediaVideoSurface video_surface_to_ffi(VideoSurface const& surface)
{
    LadybirdMediaVideoSurface ffi_surface {};
    ffi_surface.id = surface.id();
#if defined(AK_OS_MACOS)
    ffi_surface.io_surface = surface.io_surface().core_foundation_pointer();
#elif defined(AK_OS_LINUX)
    auto const& dma_buf = surface.dma_buf();
    ffi_surface.width = dma_buf.size.width();
    ffi_surface.height = dma_buf.size.height();
    ffi_surface.modifier = dma_buf.modifier;
    ffi_surface.drm_format = dma_buf.drm_format;
    ffi_surface.object_count = dma_buf.objects.size();
    for (size_t index = 0; index < dma_buf.objects.size(); index++)
        ffi_surface.objects[index] = dma_buf.objects[index].fd();
    ffi_surface.plane_count = dma_buf.planes.size();
    for (size_t index = 0; index < dma_buf.planes.size(); index++)
        ffi_surface.planes[index] = { dma_buf.planes[index].object_index, dma_buf.planes[index].offset, dma_buf.planes[index].pitch };
#elif defined(AK_OS_WINDOWS)
    ffi_surface.shared_texture_handle = reinterpret_cast<intptr_t>(surface.shared_texture_handle().native());
    ffi_surface.width = surface.size().width();
    ffi_surface.height = surface.size().height();
    ffi_surface.bit_depth = surface.bit_depth();
#endif
    return ffi_surface;
}

DecoderErrorOr<LadybirdMediaVideoFrame> video_frame_to_ffi(VideoFrame const& frame)
{
    auto buffer = frame.pixel_buffer();
    auto surface = frame.surface();
    if ((!buffer.is_valid() && !surface) || frame.attached_alpha().has_value())
        return DecoderError::with_description(DecoderErrorCategory::NotImplemented, "Only a frame in a slot of a frame pool or in a surface can be handed to Rust"sv);

    NonnullRefPtr storage = frame.storage();
    LadybirdMediaVideoSurface ffi_surface {};
    if (surface)
        ffi_surface = video_surface_to_ffi(*surface);
    return LadybirdMediaVideoFrame {
        .timestamp = AK::SharedMemoryCodec<AK::Duration>::encode(frame.timestamp()),
        .duration = AK::SharedMemoryCodec<AK::Duration>::encode(frame.duration()),
        .width = frame.width(),
        .height = frame.height(),
        .color_metadata = color_metadata_to_ffi(frame.color_metadata()),
        .bit_depth = frame.bit_depth(),
        .subsampling_x = frame.subsampling().x(),
        .subsampling_y = frame.subsampling().y(),
        .has_alpha_type = frame.alpha_type().has_value(),
        .alpha_type = frame.alpha_type().value_or(Gfx::AlphaType::Premultiplied),
        .shared_memory = shared_memory_of(buffer),
        .pixels = buffer.data<u8>(),
        .pixels_size = buffer.size(),
        .storage = &storage.leak_ref(),
        .has_surface = surface != nullptr,
        .surface = ffi_surface,
    };
}

CodedFrame::BorrowedData coded_frame_data_from_ffi(LadybirdMediaCodedFrame const& ffi_frame)
{
    CodedFrame::BorrowedData data { .data = to_bytes(ffi_frame.data), .new_codec_configuration = {}, .alpha_data = to_bytes(ffi_frame.alpha_data) };
    if (ffi_frame.has_new_codec_configuration)
        data.new_codec_configuration = to_bytes(ffi_frame.new_codec_configuration);
    return data;
}

CodedFrame coded_frame_from_ffi(LadybirdMediaCodedFrame const& ffi_frame, CodedFrame::BorrowedData const& data)
{
    auto frame = CodedFrame::borrowing(ffi_frame.codec_id, to_duration(ffi_frame.presentation_timestamp), to_duration(ffi_frame.decode_timestamp), to_duration(ffi_frame.duration), ffi_frame.flags, data);
    frame.set_leading_discard(to_duration(ffi_frame.leading_discard));
    frame.set_trailing_discard(to_duration(ffi_frame.trailing_discard));
    if (ffi_frame.maximum_scene_luminance > 0)
        frame.set_maximum_scene_luminance(ffi_frame.maximum_scene_luminance);
    frame.set_bitstream_metadata(bitstream_metadata_from_ffi(ffi_frame.bitstream_metadata));
    return frame;
}

template<typename Decoder>
void give_name(Decoder const& decoder, void* context, LadybirdMediaReceiveBytes receive_name)
{
    auto name = decoder.name();
    auto bytes = name.bytes();
    receive_name(context, bytes.data(), bytes.size());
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

bool ladybird_media_video_decoder_registration_capabilities(VideoDecoderRegistration const* registration, LadybirdMediaBytes encoded_codec, LadybirdMediaDecoderCapabilities* capabilities)
{
    auto codec = decode_parsed_codec(encoded_codec);
    if (codec.is_error())
        return false;
    return write_capabilities(registration->capabilities(codec.value()), capabilities);
}

DecoderError* ladybird_media_video_decoder_registration_create(VideoDecoderRegistration const* registration, CodecID codec_id, LadybirdMediaBytes codec_initialization_data, VideoDecoder** decoder)
{
    auto decoder_or_error = registration->create(codec_id, to_bytes(codec_initialization_data));
    if (decoder_or_error.is_error())
        return to_ffi_decoder_error(decoder_or_error.release_error());
    *decoder = decoder_or_error.release_value().leak_ptr();
    return nullptr;
}

void ladybird_media_video_decoder_destroy(VideoDecoder* decoder)
{
    delete decoder;
}

bool ladybird_media_video_decoder_restricts_to_base_layer(VideoDecoder const* decoder)
{
    return decoder->restricts_to_base_layer();
}

void ladybird_media_video_decoder_set_storage_freed_callback(VideoDecoder* decoder, LadybirdMediaStorageFreedCallback callback)
{
    if (!callback.call) {
        decoder->set_storage_freed_callback(nullptr);
        return;
    }
    decoder->set_storage_freed_callback([context = Core::ForeignCallbackContext { callback.context, callback.destroy_context }, call = callback.call] {
        call(context.context());
    });
}

void ladybird_media_video_decoder_set_decode_completed_callback(VideoDecoder* decoder, LadybirdMediaDecodeCompletedCallback callback)
{
    if (!callback.call) {
        decoder->set_decode_completed_callback(nullptr);
        return;
    }
    decoder->set_decode_completed_callback([context = Core::ForeignCallbackContext { callback.context, callback.destroy_context }, call = callback.call](DecodeCompletion completion) {
        call(context.context(), completion);
    });
}

bool ladybird_media_video_decoder_has_any_decode_in_progress(VideoDecoder const* decoder)
{
    return decoder->has_any_decode_in_progress();
}

DecoderError* ladybird_media_video_decoder_receive_coded_data(VideoDecoder* decoder, LadybirdMediaCodedFrame const* coded_frame, DecodeIntent intent)
{
    auto data = coded_frame_data_from_ffi(*coded_frame);
    auto result = decoder->receive_coded_data(coded_frame_from_ffi(*coded_frame, data), intent);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    return nullptr;
}

void ladybird_media_video_decoder_signal_end_of_stream(VideoDecoder* decoder)
{
    decoder->signal_end_of_stream();
}

DecoderError* ladybird_media_video_decoder_take_next_output(VideoDecoder* decoder, LadybirdMediaColorMetadata const* container_color_metadata, bool has_target, LadybirdMediaDuration target, LadybirdMediaVideoFrame* ffi_frame)
{
    Optional<AK::Duration> optional_target;
    if (has_target)
        optional_target = to_duration(target);
    auto frame_or_error = decoder->take_next_output(color_metadata_from_ffi(*container_color_metadata), optional_target);
    if (frame_or_error.is_error())
        return to_ffi_decoder_error(frame_or_error.release_error());
    auto ffi_frame_or_error = video_frame_to_ffi(frame_or_error.value());
    if (ffi_frame_or_error.is_error())
        return to_ffi_decoder_error(ffi_frame_or_error.release_error());
    *ffi_frame = ffi_frame_or_error.release_value();
    return nullptr;
}

void ladybird_media_video_decoder_flush(VideoDecoder* decoder)
{
    decoder->flush();
}

void ladybird_media_video_decoder_name(VideoDecoder const* decoder, void* context, LadybirdMediaReceiveBytes receive_name)
{
    give_name(*decoder, context, receive_name);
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

bool ladybird_media_audio_decoder_registration_capabilities(AudioDecoderRegistration const* registration, LadybirdMediaBytes encoded_codec, LadybirdMediaDecoderCapabilities* capabilities)
{
    auto codec = decode_parsed_codec(encoded_codec);
    if (codec.is_error())
        return false;
    return write_capabilities(registration->capabilities(codec.value()), capabilities);
}

DecoderError* ladybird_media_audio_decoder_registration_create(AudioDecoderRegistration const* registration, CodecID codec_id, Audio::SampleSpecification const* sample_specification, LadybirdMediaBytes codec_initialization_data, AudioDecoder** decoder)
{
    auto decoder_or_error = registration->create(codec_id, *sample_specification, to_bytes(codec_initialization_data));
    if (decoder_or_error.is_error())
        return to_ffi_decoder_error(decoder_or_error.release_error());
    *decoder = decoder_or_error.release_value().leak_ptr();
    return nullptr;
}

void ladybird_media_audio_decoder_destroy(AudioDecoder* decoder)
{
    delete decoder;
}

DecoderError* ladybird_media_audio_decoder_receive_coded_data(AudioDecoder* decoder, LadybirdMediaCodedFrame const* coded_frame)
{
    auto data = coded_frame_data_from_ffi(*coded_frame);
    auto result = decoder->receive_coded_data(coded_frame_from_ffi(*coded_frame, data));
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    return nullptr;
}

void ladybird_media_audio_decoder_signal_end_of_stream(AudioDecoder* decoder)
{
    decoder->signal_end_of_stream();
}

DecoderError* ladybird_media_audio_decoder_write_next_block(AudioDecoder* decoder, AudioBlock* block)
{
    auto result = decoder->write_next_block(*block);
    if (result.is_error())
        return to_ffi_decoder_error(result.release_error());
    return nullptr;
}

void ladybird_media_audio_decoder_flush(AudioDecoder* decoder)
{
    decoder->flush();
}

void ladybird_media_audio_decoder_name(AudioDecoder const* decoder, void* context, LadybirdMediaReceiveBytes receive_name)
{
    give_name(*decoder, context, receive_name);
}
