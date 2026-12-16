/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/SkiaBackendContext.h>
#include <Compositor/VideoFrameSkia.h>
#include <Compositor/VideoFrameView.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/VulkanContext.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#include <LibMediaCodecs/Vulkan/VulkanVideoDevice.h>
#include <LibPlatformFeatures/ProcessFeatures.h>
#include <LibTest/TestCase.h>

// Tests/LibMedia/RustDemuxer/src/vulkan_decoded_frame.rs defines these functions.
extern "C" {
struct LadybirdMediaTestVideoFrame;

using LadybirdMediaTestWriteError = void (*)(void* context, u8 category, u8 const* description, size_t size);

LadybirdMediaTestVideoFrame const* ladybird_media_test_decode_first_video_frame_with_vulkan(u8 const* data, size_t size, LadybirdMediaVideoFrameView* view, void* error_context, LadybirdMediaTestWriteError);
void ladybird_media_test_video_frame_release(LadybirdMediaTestVideoFrame const*);
}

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

// A frame that the Rust Vulkan decoder decoded, which the view borrows from.
class DecodedVideoFrame {
    AK_MAKE_NONCOPYABLE(DecodedVideoFrame);
    AK_MAKE_NONMOVABLE(DecodedVideoFrame);

public:
    AK_ALLOC_WITH_KMALLOC;

    static Media::DecoderErrorOr<NonnullOwnPtr<DecodedVideoFrame>> decode_first_frame(StringView path)
    {
        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
        auto data = MUST(file->read_until_eof());
        Compositor::VideoFrameView view;
        Optional<Media::DecoderError> error;
        auto const* frame = ladybird_media_test_decode_first_video_frame_with_vulkan(data.data(), data.size(), &view, &error, write_error);
        if (frame == nullptr)
            return error.release_value();
        return adopt_own(*new DecodedVideoFrame(frame, view));
    }

    ~DecodedVideoFrame() { ladybird_media_test_video_frame_release(m_frame); }

    Compositor::VideoFrameView const& view() const { return m_view; }

    // The view with the frame's luma attached to the frame as alpha.
    Compositor::VideoFrameView view_with_alpha_from_itself(Gfx::AlphaType alpha_type) const
    {
        auto view = m_view;
        view.has_alpha_type = true;
        view.alpha_type = alpha_type;
        view.has_attached_alpha = true;
        view.attached_alpha_bit_depth = m_view.bit_depth;
        view.attached_alpha_pixels = m_view.pixels;
        return view;
    }

private:
    DecodedVideoFrame(LadybirdMediaTestVideoFrame const* frame, Compositor::VideoFrameView view)
        : m_frame(frame)
        , m_view(view)
    {
    }

    static void write_error(void* context, u8 category, u8 const* description, size_t size)
    {
        auto& error = *static_cast<Optional<Media::DecoderError>*>(context);
        error = Media::DecoderError::with_description(static_cast<Media::DecoderErrorCategory>(category), ByteString { ReadonlyBytes { description, size } });
    }

    LadybirdMediaTestVideoFrame const* m_frame;
    Compositor::VideoFrameView m_view;
};

// Machines that must have every Vulkan video decoder set LADYBIRD_REQUIRE_SYSTEM_DECODERS, which fails the test instead.
void skip_unless_decoders_are_required(StringView reason)
{
    auto required = Core::Environment::get("LADYBIRD_REQUIRE_SYSTEM_DECODERS"sv);
    if (required.has_value() && !required.value().is_empty()) {
        FAIL(ByteString::formatted("{}, and LADYBIRD_REQUIRE_SYSTEM_DECODERS is set", reason));
        return;
    }
    warnln("{}, skipping", reason);
}

OwnPtr<DecodedVideoFrame> decode_first_frame_onto_a_surface(StringView path)
{
    if (!create_process_device() || !skia_backend_context()) {
        skip_unless_decoders_are_required("No Vulkan device can decode video and draw it"sv);
        return nullptr;
    }
    Compositor::allow_video_surface_import();
    auto frame = DecodedVideoFrame::decode_first_frame(path);
    if (frame.is_error()) {
        EXPECT_EQ(frame.error().category(), Media::DecoderErrorCategory::NotImplemented);
        skip_unless_decoders_are_required(ByteString::formatted("No Vulkan decoder decodes {}: {}", path, frame.error().description()));
        return nullptr;
    }
    EXPECT(Compositor::pixels_are_in_surface(frame.value()->view().pixels));
    return frame.release_value();
}

void expect_frame_drawn_as_premultiplied_pixel(Compositor::VideoFrameView const& frame, Gfx::IntPoint position, Array<u8, 4> expected_rgba)
{
    auto bitmap = MUST(Compositor::bitmap_from_video_frame(frame, skia_backend_context())).bitmap;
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
    auto frame = decode_first_frame_onto_a_surface("../LibMedia/hevc_gray_128.mp4"sv);
    if (!frame)
        return;

    expect_frame_drawn_as_premultiplied_pixel(frame->view_with_alpha_from_itself(Gfx::AlphaType::Unpremultiplied), { 80, 80 }, { 65, 65, 65, 128 });
    expect_frame_drawn_as_premultiplied_pixel(frame->view_with_alpha_from_itself(Gfx::AlphaType::Premultiplied), { 80, 80 }, { 128, 128, 128, 128 });
}
