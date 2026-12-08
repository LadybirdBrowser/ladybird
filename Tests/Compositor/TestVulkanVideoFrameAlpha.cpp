/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/SkiaBackendContext.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCore/File.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/VulkanContext.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibMediaCodecs/Vulkan/VulkanVideoDevice.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <LibTest/TestCase.h>

namespace {

Optional<Gfx::VulkanContext> const& vulkan_context()
{
    static auto context = [] -> Optional<Gfx::VulkanContext> {
        auto context = Gfx::create_vulkan_context();
        if (context.is_error())
            return {};
        return context.release_value();
    }();
    return context;
}

RefPtr<Gfx::SkiaBackendContext> skia_backend_context()
{
    static auto context = [] -> RefPtr<Gfx::SkiaBackendContext> {
        if (!vulkan_context().has_value())
            return nullptr;
        return Gfx::SkiaBackendContext::create_vulkan_context(vulkan_context().value());
    }();
    return context;
}

// Sets up the process as VideoDecoderServer would with nothing blocked, decoding on the device that draws.
bool create_process_device()
{
    if (Media::VulkanVideoDevice::the() != nullptr)
        return true;

    static auto initialized_process = [] {
        PlatformFeatures::ProcessFeatures::initialize_for_current_process(MUST(PlatformFeatures::ProcessFeatures::from_string(PlatformFeatures::FeatureProcess::VideoDecoderServer,
            "vulkan_video,vulkan_video.system_ffmpeg,vulkan_video.system_ffmpeg.direct_export,vulkan_video.system_ffmpeg.h265"sv)));
        MUST(Media::FFmpeg::load_bundled_ffmpeg());
        Media::FFmpeg::SystemFFmpeg::load();
        return true;
    }();
    (void)initialized_process;

    if (!vulkan_context().has_value())
        return false;
    return !Media::VulkanVideoDevice::create_for_process(Gfx::gpu_device_identity_of(vulkan_context()->physical_device)).is_error();
}

using VideoDecoderFactory = Function<Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>>(Media::ParsedCodec const&, Media::CodedFrame const&)>;

// Decodes the first frame of a file with the decoder the factory creates for it.
Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> decode_first_frame(StringView path, VideoDecoderFactory const& create_decoder)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
    MUST(demuxer->create_context_for_track(track));

    auto first_sample = MUST(demuxer->get_next_sample_for_track(track));
    auto decoder = TRY(create_decoder(Media::parsed_codec_for_coded_frame(first_sample, track.parsed_codec()), first_sample));

    TRY(decoder->receive_coded_data(first_sample, Media::DecodeIntent::Output));
    while (true) {
        auto frame_result = decoder->take_next_output(track.video_data().color_metadata);
        if (!frame_result.is_error() || frame_result.error().category() != Media::DecoderErrorCategory::NeedsMoreInput)
            return frame_result;
        auto sample_result = demuxer->get_next_sample_for_track(track);
        if (sample_result.is_error()) {
            decoder->signal_end_of_stream();
            continue;
        }
        TRY(decoder->receive_coded_data(sample_result.release_value(), Media::DecodeIntent::Output));
    }
}

RefPtr<Media::VideoFrame> decode_first_frame_onto_a_surface(StringView path, VideoDecoderFactory const& create_decoder)
{
    if (!create_process_device() || !skia_backend_context()) {
        warnln("No Vulkan device can decode video and draw it, skipping");
        return nullptr;
    }
    Compositor::allow_video_surface_import();
    auto frame = decode_first_frame(path, create_decoder);
    if (frame.is_error()) {
        EXPECT_EQ(frame.error().category(), Media::DecoderErrorCategory::NotImplemented);
        warnln("No Vulkan decoder decodes {}, skipping: {}", path, frame.error().description());
        return nullptr;
    }
    EXPECT_NE(frame.value()->surface(), nullptr);
    return frame.release_value();
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_vulkan_decoder(Media::ParsedCodec const& codec, Media::CodedFrame const& first_sample)
{
    return Media::FFmpeg::FFmpegVulkanVideoDecoder::try_create(codec.codec_id(), first_sample.new_codec_configuration().value());
}

// The Compositor draws frames through views that borrow their pixels. These helpers view surfaces and frames that the
// test keeps alive for as long as it uses the views.
Compositor::VideoFramePixelsView pixels_view_of(Media::VideoFrameStorage const& storage)
{
    Compositor::VideoFramePixelsView view;
    if (auto surface = storage.surface()) {
        auto const& dma_buf = surface->dma_buf();
        view.surface_id = surface->id();
        view.surface_width = surface->size().width();
        view.surface_height = surface->size().height();
        view.drm_format = dma_buf.drm_format;
        view.drm_modifier = dma_buf.modifier;
        view.dma_buf_object_count = dma_buf.objects.size();
        for (size_t i = 0; i < dma_buf.objects.size(); i++)
            view.dma_buf_objects[i] = dma_buf.objects[i].fd();
        view.dma_buf_plane_count = dma_buf.planes.size();
        for (size_t i = 0; i < dma_buf.planes.size(); i++)
            view.dma_buf_planes[i] = { .object_index = dma_buf.planes[i].object_index, .offset = dma_buf.planes[i].offset, .pitch = dma_buf.planes[i].pitch };
        return view;
    }
    auto buffer = storage.pixel_buffer();
    view.shared_memory = buffer.fd();
    view.shared_memory_size = buffer.size();
    view.mapping = buffer.data<u8>();
    view.mapping_size = buffer.size();
    return view;
}

Compositor::VideoFrameView view_of(Media::VideoFrame const& frame)
{
    Compositor::VideoFrameView view;
    view.id = frame.id();
    view.sender_id = frame.storage()->sender_id();
    view.timestamp = AK::SharedMemoryCodec<AK::Duration>::encode(frame.timestamp());
    view.duration = AK::SharedMemoryCodec<AK::Duration>::encode(frame.duration());
    view.width = frame.width();
    view.height = frame.height();
    view.color_metadata = Media::color_metadata_to_ffi(frame.color_metadata());
    view.bit_depth = frame.bit_depth();
    view.subsampling_x = frame.subsampling().x();
    view.subsampling_y = frame.subsampling().y();
    view.has_alpha_type = frame.alpha_type().has_value();
    view.alpha_type = frame.alpha_type().value_or(Gfx::AlphaType::Premultiplied);
    view.pixels = pixels_view_of(*frame.storage());
    if (auto const& attached_alpha = frame.attached_alpha(); attached_alpha.has_value()) {
        view.has_attached_alpha = true;
        view.attached_alpha_bit_depth = attached_alpha->bit_depth;
        view.attached_alpha_pixels = pixels_view_of(*attached_alpha->storage);
    }
    return view;
}

void expect_frame_drawn_as_premultiplied_pixel(Media::VideoFrame const& frame, Gfx::IntPoint position, Array<u8, 4> expected_rgba)
{
    auto bitmap = MUST(Compositor::bitmap_from_video_frame(view_of(frame), skia_backend_context())).bitmap;
    auto const* pixel = bitmap->scanline_u8(position.y()) + (static_cast<size_t>(position.x()) * 4);
    Array<u8, 4> rgba { pixel[2], pixel[1], pixel[0], pixel[3] };
    for (size_t i = 0; i < 4; i++) {
        if (abs(rgba[i] - expected_rgba[i]) > 3) {
            FAIL(MUST(String::formatted("Drawn as {}, expected {}", rgba.span(), expected_rgba.span())));
            return;
        }
    }
}

}

// The clip's luma is 128 throughout, studio range, so its grey is about 130, and taken as alpha it is 128.
TEST_CASE(frames_with_alpha_attached_in_a_surface_are_drawn_premultiplied_once)
{
    auto frame = decode_first_frame_onto_a_surface("../LibMedia/hevc_gray_128.mp4"sv, create_vulkan_decoder);
    if (!frame)
        return;

    auto straight = MUST(frame->with_alpha_from(*frame, Gfx::AlphaType::Unpremultiplied));
    expect_frame_drawn_as_premultiplied_pixel(*straight, { 80, 80 }, { 65, 65, 65, 128 });
    auto premultiplied = MUST(frame->with_alpha_from(*frame, Gfx::AlphaType::Premultiplied));
    expect_frame_drawn_as_premultiplied_pixel(*premultiplied, { 80, 80 }, { 128, 128, 128, 128 });
}
