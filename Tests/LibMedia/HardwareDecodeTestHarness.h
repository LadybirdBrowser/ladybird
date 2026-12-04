/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibGfx/VulkanContext.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <LibTest/TestCase.h>

#include "TestMediaCommon.h"

#ifdef AK_OS_WINDOWS
#    include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>

#    include <AK/Windows.h>
#    include <d3d12.h>
#    include <wrl/client.h>
#endif

// Sets up the process's features once, as a VideoDecoderServer with nothing blocked would. Each suite runs in its own
// process.
static inline void initialize_video_decoder_server_features(StringView features)
{
    static bool is_initialized = false;
    if (is_initialized)
        return;
    PlatformFeatures::ProcessFeatures::initialize_for_current_process(MUST(PlatformFeatures::ProcessFeatures::from_string(PlatformFeatures::FeatureProcess::VideoDecoderServer, features)));
    is_initialized = true;
}

#ifdef USE_VULKAN
// Creates the process's device on the first of the machine's Vulkan devices that it can be created on.
static inline bool create_on_first_capable_vulkan_device(u32 api_version, Function<bool(VkPhysicalDevice)> const& create_on)
{
    VkApplicationInfo application_info {};
    application_info.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    application_info.apiVersion = api_version;
    VkInstanceCreateInfo instance_info {};
    instance_info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    instance_info.pApplicationInfo = &application_info;
    VkInstance instance = VK_NULL_HANDLE;
    if (vkCreateInstance(&instance_info, nullptr, &instance) != VK_SUCCESS)
        return false;
    ScopeGuard destroy_instance = [&] { vkDestroyInstance(instance, nullptr); };

    u32 count = 0;
    vkEnumeratePhysicalDevices(instance, &count, nullptr);
    Vector<VkPhysicalDevice> physical_devices;
    physical_devices.resize(count);
    vkEnumeratePhysicalDevices(instance, &count, physical_devices.data());
    for (auto* physical_device : physical_devices) {
        if (create_on(physical_device))
            return true;
    }
    return false;
}
#endif

// Decodes test files through one hardware decoder. A machine whose GPU or driver cannot decode or export a stream
// skips its test, so these only fail where decoding goes wrong.
using HardwareDecoderFactory = Function<Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>>(Media::CodecID, ReadonlyBytes)>;

struct HardwareDecodedFrame {
    AK::Duration timestamp;
    Gfx::Size<u32> size;
    u8 bit_depth { 0 };
    // A DRM format on Linux, and a DXGI format on Windows.
    u32 surface_format { 0 };
    Gfx::IntSize surface_size;
};

static inline u32 surface_format_of(Media::VideoSurface const& surface)
{
#if defined(AK_OS_LINUX)
    return surface.dma_buf().drm_format;
#elif defined(AK_OS_WINDOWS)
    Microsoft::WRL::ComPtr<ID3D12Resource> texture;
    auto* device = Media::D3D12VideoDevice::the()->device();
    if (FAILED(device->OpenSharedHandle(to_handle(surface.shared_texture_handle().fd()), IID_PPV_ARGS(&texture))))
        return DXGI_FORMAT_UNKNOWN;
    return texture->GetDesc().Format;
#else
    (void)surface;
    return 0;
#endif
}

struct HardwareDecoding {
    NonnullOwnPtr<Media::VideoDecoder> decoder;
    NonnullRefPtr<Media::Demuxer> demuxer;
    Media::Track track;
    mutable size_t given_sample_count { 1 };
    // The index of the sample that the decoder refused, if it refused one.
    mutable Optional<size_t> refused_sample;

    Media::DecoderErrorOr<NonnullRefPtr<Media::VideoFrame>> next_frame() const
    {
        while (true) {
            auto frame_result = decoder->take_next_output(track.video_data().color_metadata);
            if (!frame_result.is_error() || frame_result.error().category() != Media::DecoderErrorCategory::NeedsMoreInput)
                return frame_result;

            auto sample_result = demuxer->get_next_sample_for_track(track);
            if (sample_result.is_error()) {
                if (sample_result.error().category() != Media::DecoderErrorCategory::EndOfStream)
                    return sample_result.release_error();
                decoder->signal_end_of_stream();
                continue;
            }
            if (auto result = decoder->receive_coded_data(sample_result.release_value(), Media::DecodeIntent::Output); result.is_error()) {
                refused_sample = given_sample_count;
                return result.release_error();
            }
            given_sample_count++;
        }
    }

    Media::DecoderError decode_all(Vector<HardwareDecodedFrame>& frames) const
    {
        while (true) {
            auto frame_result = next_frame();
            if (frame_result.is_error())
                return frame_result.release_error();
            auto frame = frame_result.release_value();
            HardwareDecodedFrame decoded { frame->timestamp(), frame->size(), frame->bit_depth(), 0, {} };
            if (auto surface = frame->surface()) {
                decoded.surface_format = surface_format_of(*surface);
                decoded.surface_size = surface->size();
            }
            frames.append(decoded);
        }
    }
};

struct DemuxedTrack {
    NonnullRefPtr<Media::Demuxer> demuxer;
    Media::Track track;
};

static inline DemuxedTrack open_video_track(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video));
    VERIFY(track.has_value());
    MUST(demuxer->create_context_for_track(*track));
    return { move(demuxer), track.release_value() };
}

static inline Optional<HardwareDecoding> open_hardware_decoding(StringView acceleration_name, StringView path, Media::CodecID codec_id, HardwareDecoderFactory const& create_decoder)
{
    auto [demuxer, track] = open_video_track(path);

    auto first_sample = MUST(demuxer->get_next_sample_for_track(track));
    auto start_decoding = [&] -> Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> {
        auto decoder = TRY(create_decoder(codec_id, first_sample.new_codec_configuration().value_or({})));
        // Whether the device can decode and export the stream is only known once the first frame negotiates its format.
        TRY(decoder->receive_coded_data(first_sample, Media::DecodeIntent::Output));
        return decoder;
    };
    auto decoder_result = start_decoding();
    if (decoder_result.is_error()) {
        if (decoder_result.error().category() == Media::DecoderErrorCategory::NotImplemented) {
            warnln("No {} decoder for codec {}, skipping: {}", acceleration_name, codec_id, decoder_result.error().description());
            return {};
        }
        FAIL(ByteString::formatted("Could not start {} decoding of codec {}: {}", acceleration_name, codec_id, decoder_result.error().description()));
        return {};
    }
    return HardwareDecoding { decoder_result.release_value(), demuxer, track, 1, {} };
}

static inline size_t sample_count_of(StringView path)
{
    auto [demuxer, track] = open_video_track(path);
    size_t count = 0;
    while (true) {
        auto sample = demuxer->get_next_sample_for_track(track);
        if (sample.is_error()) {
            EXPECT_EQ(sample.error().category(), Media::DecoderErrorCategory::EndOfStream);
            return count;
        }
        count++;
    }
}

// NVIDIA's VA-API driver exports each plane in a buffer of its own, which a decoder refuses to hand out.
static inline bool skips_frames_the_driver_cannot_export(HardwareDecoding const& decoding, Media::DecoderError const& error)
{
    if (decoding.refused_sample.has_value() || error.category() != Media::DecoderErrorCategory::NotImplemented)
        return false;
    warnln("The driver cannot export the frames, skipping: {}", error.description());
    return true;
}

static inline void expect_every_frame_exported(StringView acceleration_name, StringView path, Media::CodecID codec_id, HardwareDecoderFactory const& create_decoder, u8 bit_depth, u32 surface_format)
{
    auto decoding = open_hardware_decoding(acceleration_name, path, codec_id, create_decoder);
    if (!decoding.has_value())
        return;

    Vector<HardwareDecodedFrame> frames;
    auto error = decoding->decode_all(frames);
    if (skips_frames_the_driver_cannot_export(*decoding, error))
        return;
    EXPECT_EQ(error.category(), Media::DecoderErrorCategory::EndOfStream);
    EXPECT_EQ(frames.size(), sample_count_of(path));

    for (size_t i = 0; i < frames.size(); i++) {
        auto const& frame = frames[i];
        if (i > 0)
            EXPECT(frames[i - 1].timestamp < frame.timestamp);
        EXPECT_EQ(frame.bit_depth, bit_depth);
        EXPECT_EQ(frame.surface_format, surface_format);
        EXPECT(frame.size.width() <= static_cast<u32>(frame.surface_size.width()));
        EXPECT(frame.size.height() <= static_cast<u32>(frame.surface_size.height()));
    }
}

static inline void expect_every_frame_across_a_size_change(StringView acceleration_name, StringView path, Media::CodecID codec_id, HardwareDecoderFactory const& create_decoder, size_t frame_count, Gfx::Size<u32> first_size, Gfx::Size<u32> second_size)
{
    auto decoding = open_hardware_decoding(acceleration_name, path, codec_id, create_decoder);
    if (!decoding.has_value())
        return;

    Vector<HardwareDecodedFrame> frames;
    auto error = decoding->decode_all(frames);
    if (skips_frames_the_driver_cannot_export(*decoding, error))
        return;
    EXPECT_EQ(error.category(), Media::DecoderErrorCategory::EndOfStream);
    EXPECT_EQ(frames.size(), frame_count);

    size_t size_changes = 0;
    for (size_t i = 0; i < frames.size(); i++) {
        auto const& frame = frames[i];
        // A larger sequence must not be decoded into the smaller one's surfaces.
        EXPECT(frame.size.width() <= static_cast<u32>(frame.surface_size.width()));
        EXPECT(frame.size.height() <= static_cast<u32>(frame.surface_size.height()));
        if (i == 0)
            continue;
        EXPECT(frames[i - 1].timestamp < frame.timestamp);
        if (frames[i - 1].size != frame.size)
            size_changes++;
    }
    EXPECT_EQ(size_changes, 1u);
    if (!frames.is_empty()) {
        EXPECT_EQ(frames.first().size, first_size);
        EXPECT_EQ(frames.last().size, second_size);
    }
}

static inline void expect_an_inter_frame_size_change_to_need_another_decoder(StringView acceleration_name, HardwareDecoderFactory const& create_decoder)
{
    auto decoding = open_hardware_decoding(acceleration_name, "./vp9_inter_frame_resize.webm"sv, Media::CodecID::VP9, create_decoder);
    if (!decoding.has_value())
        return;

    Vector<HardwareDecodedFrame> frames;
    auto error = decoding->decode_all(frames);
    if (skips_frames_the_driver_cannot_export(*decoding, error))
        return;
    EXPECT_EQ(error.category(), Media::DecoderErrorCategory::NotImplemented);
    // The keyframe decodes, and the inter-frame after it, which changes the size, is refused.
    EXPECT_EQ(decoding->refused_sample, 1u);
    for (auto const& frame : frames)
        EXPECT_EQ(frame.size, Gfx::Size<u32>(1280, 720));
}

// The file's mastering display and content light levels are only in metadata OBUs, which must survive the decoder.
static inline void expect_the_high_dynamic_range_metadata_in_the_bitstream(StringView acceleration_name, HardwareDecoderFactory const& create_decoder)
{
    auto decoding = open_hardware_decoding(acceleration_name, "./av1_hdr_metadata_in_webm.webm"sv, Media::CodecID::AV1, create_decoder);
    if (!decoding.has_value())
        return;

    auto frame_result = decoding->next_frame();
    if (frame_result.is_error() && skips_frames_the_driver_cannot_export(*decoding, frame_result.error()))
        return;
    auto frame = MUST(move(frame_result));
    auto const& color_metadata = frame->color_metadata();
    EXPECT(color_metadata.content_light_level_information.has_value());
    if (color_metadata.content_light_level_information.has_value()) {
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_content_light_level, 1005);
        EXPECT_EQ(color_metadata.content_light_level_information->maximum_frame_average_light_level, 315);
    }
    EXPECT(color_metadata.mastering_display_color_volume.has_value());
    if (color_metadata.mastering_display_color_volume.has_value())
        EXPECT_APPROXIMATE(color_metadata.mastering_display_color_volume->maximum_luminance, 1000.0);
}

static inline void expect_scene_peaks_of_every_frame(StringView acceleration_name, StringView path, Span<ExpectedScenePeak const> expected_scene_peaks, HardwareDecoderFactory const& create_decoder)
{
    ScenePeakChecker scene_peaks { expected_scene_peaks };
    auto decoding = open_hardware_decoding(acceleration_name, path, Media::CodecID::H265, create_decoder);
    if (!decoding.has_value())
        return;

    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding->next_frame();
        if (frame_result.is_error()) {
            if (skips_frames_the_driver_cannot_export(*decoding, frame_result.error()))
                return;
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        auto const& frame = *frame_result.value();
        scene_peaks.check(frame.timestamp(), frame.color_metadata().maximum_scene_luminance);
        frame_count++;
    }
    EXPECT_EQ(frame_count, expected_scene_peaks.size());
    scene_peaks.expect_every_frame_checked();
}
