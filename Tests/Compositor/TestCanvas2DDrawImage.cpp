/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/CanvasHost.h>
#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaPainter.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibTest/TestCase.h>
#include <core/SkBitmap.h>
#include <core/SkCanvas.h>
#include <core/SkColorSpace.h>
#include <core/SkImage.h>
#include <gpu/ganesh/GrDirectContext.h>

namespace {

class Resources final : public Compositor::PainterResources {
public:
    RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context() const override { return skia_backend_context_of_canvas; }
    Gfx::Font const* font(Compositing::FontResourceId) const override { return nullptr; }
    Compositing::RegisteredImageFrame const* image_frame(Compositing::ImageFrameResourceId) const override { return registered_image_frame.ptr(); }
    sk_sp<SkImage> image_of_image_frame(Compositing::RegisteredImageFrame const& image_frame, Compositing::ImageFrameResourceId) const override
    {
        return Compositor::image_of_canvas_image_frame(image_frame.frame(), skia_backend_context_of_canvas);
    }
    sk_sp<SkImage> image_of_canvas(Gfx::PaintingSurface const&) const override { return nullptr; }
    sk_sp<SkImage> image_of_video_frame(Media::VideoSinkHandle, LadybirdMediaRustVideoFrame const*, Gfx::IntSize& picture_size) const override
    {
        picture_size = video_frame_picture_size;
        return video_frame_image;
    }

    RefPtr<Gfx::SkiaBackendContext> skia_backend_context_of_canvas;
    RefPtr<Compositing::RegisteredImageFrame> registered_image_frame;
    sk_sp<SkImage> video_frame_image;
    Gfx::IntSize video_frame_picture_size;
};

void draw_image(Compositor::SkiaPainter& painter, Compositing::RustFFI::FfiImageSource const& source, Gfx::FloatRect src_rect, Gfx::FloatRect dst_rect, Gfx::ScalingMode scaling_mode)
{
    Compositing::RustFFI::ImageDraw draw {};
    draw.src_rect = src_rect;
    draw.dst_rect = dst_rect;
    draw.scaling_mode = scaling_mode;
    draw.compositing_and_blending_operator = Gfx::CompositingAndBlendingOperator::SourceOver;
    draw.opacity = 1;
    auto raster_painter = painter.raster_painter();
    auto draw_found_image = [&](void const* image) { raster_painter.draw_image(raster_painter.context, image, &draw); };
    raster_painter.with_image(raster_painter.context, &source, [](void* context, void const* image) { (*static_cast<decltype(draw_found_image)*>(context))(image); }, &draw_found_image);
}

struct CanvasPainting {
    CanvasPainting(Resources const& resources, Gfx::IntSize size)
        : surface(MUST(Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, resources.skia_backend_context())))
        , painter(*surface, { .matrix = Gfx::FloatMatrix4x4::identity(), .clip_bounds = surface->rect(), .allows_lcd_text = false }, resources, { .colors_are_in_surface_color_space = true, .draws_text_unhinted_and_uncached = true })
    {
    }

    NonnullRefPtr<Gfx::PaintingSurface> surface;
    Compositor::SkiaPainter painter;
};

}

TEST_CASE(drawing_strips_of_one_image_reuses_its_gpu_texture)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    auto source = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 512, 512 }));
    auto frame = MUST(Gfx::DecodedImageFrame::create(*source));
    Resources resources;
    resources.skia_backend_context_of_canvas = context;
    resources.registered_image_frame = make_ref_counted<Compositing::RegisteredImageFrame>(frame);
    CanvasPainting painting(resources, { 2, 1 });

    Compositing::RustFFI::FfiImageSource image_frame {};
    image_frame.image_frame.id = Compositing::ImageFrameResourceId { frame.id() };
    auto cache_bytes_after_drawing_strip = [&](float x) {
        draw_image(painting.painter, image_frame, { x, 0, 1, static_cast<float>(frame.height()) }, { x, 0, 1, 1 }, Gfx::ScalingMode::BilinearMipmap);
        return context->resource_cache_bytes();
    };

    auto before = context->resource_cache_bytes();
    auto after_first_strip = cache_bytes_after_drawing_strip(0);
    EXPECT(after_first_strip > before);
    EXPECT(cache_bytes_after_drawing_strip(1) < after_first_strip + frame.size_in_bytes());
}

TEST_CASE(canvas_tone_maps_an_hdr_image_too_wide_for_a_gpu_texture)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    auto texture_limit = context->sk_context()->maxTextureSize();
    if (texture_limit >= UINT16_MAX) {
        warnln("All bitmap sizes fit in a GPU texture, skipping");
        return;
    }
    auto width = texture_limit + 1;
    auto source = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { width, 1 }));
    source->set_pixel(0, 0, Gfx::Color(177, 177, 177));
    auto color_space = MUST(Gfx::ColorSpace::from_cicp({ Media::ColorPrimaries::BT2020, Media::TransferCharacteristics::SMPTE2084, Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full }, 600));
    auto frame = MUST(Gfx::DecodedImageFrame::create(*source, color_space));

    auto image = Compositor::image_of_canvas_image_frame(frame, context);
    auto reference = Compositor::image_of_canvas_image_frame(frame, nullptr);
    EXPECT(image->colorSpace() && image->colorSpace()->isSRGB());
    SkPixmap actual;
    SkPixmap expected;
    VERIFY(image->peekPixels(&actual));
    VERIFY(reference->peekPixels(&expected));
    EXPECT_EQ(actual.getColor(0, 0), expected.getColor(0, 0));
}

TEST_CASE(a_long_canvas_recording_releases_gpu_resources_as_it_draws)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    constexpr size_t cache_limit = 4 * MiB;
    context->sk_context()->setResourceCacheLimit(cache_limit);
    Resources resources;
    resources.skia_backend_context_of_canvas = context;
    resources.video_frame_picture_size = { 256, 256 };
    CanvasPainting painting(resources, { 64, 1 });
    Compositing::RustFFI::FfiImageSource source {};
    source.kind = Compositing::RustFFI::ImageSourceKind::VideoFrame;

    // Give each draw a different texture that only the pending GPU work still needs.
    for (int x = 0; x < 64; ++x) {
        SkBitmap pixels;
        VERIFY(pixels.tryAllocPixels(SkImageInfo::Make(256, 256, kBGRA_8888_SkColorType, kPremul_SkAlphaType)));
        pixels.eraseColor(x % 2 ? SK_ColorRED : SK_ColorBLUE);
        pixels.setImmutable();
        resources.video_frame_image = pixels.asImage();
        draw_image(painting.painter, source, { 0, 0, 256, 256 }, { static_cast<float>(x), 0, 1, 1 }, Gfx::ScalingMode::NearestNeighbor);
    }

    // Reading the pixels would itself flush all the draws.
    EXPECT(context->resource_cache_bytes() < 3 * cache_limit);
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, painting.surface->size()));
    painting.surface->read_into_bitmap(*bitmap);
    for (int x = 0; x < 64; ++x)
        EXPECT_EQ(bitmap->get_pixel(x, 0), Gfx::Color(x % 2 ? Gfx::Color::Red : Gfx::Color::Blue));
}

TEST_CASE(a_video_frame_is_drawn_from_its_picture_alone)
{
    // The image is a row of four red pixels, of which the picture is the first two.
    SkBitmap pixels;
    VERIFY(pixels.tryAllocPixels(SkImageInfo::Make(4, 1, kBGRA_8888_SkColorType, kPremul_SkAlphaType)));
    pixels.eraseColor(SK_ColorRED);
    pixels.setImmutable();
    Resources resources;
    resources.video_frame_image = pixels.asImage();
    resources.video_frame_picture_size = { 2, 1 };
    CanvasPainting painting(resources, { 8, 1 });

    Compositing::RustFFI::FfiImageSource video_frame {};
    video_frame.kind = Compositing::RustFFI::ImageSourceKind::VideoFrame;
    auto drawn_row = [&](Gfx::FloatRect src_rect, Gfx::FloatRect dst_rect) {
        painting.surface->canvas().clear(SK_ColorTRANSPARENT);
        draw_image(painting.painter, video_frame, src_rect, dst_rect, Gfx::ScalingMode::NearestNeighbor);
        auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 8, 1 }));
        painting.surface->read_into_bitmap(*bitmap);
        Array<bool, 8> drawn;
        for (int x = 0; x < 8; x++)
            drawn[x] = bitmap->get_pixel(x, 0).alpha() != 0;
        return drawn;
    };

    // The whole image is asked for at twice its size, and only the picture's half of the destination is drawn.
    EXPECT(drawn_row({ 0, 0, 4, 1 }, { 0, 0, 8, 1 }) == (Array { true, true, true, true, false, false, false, false }));
    // A rectangle that begins before the picture is clipped at its start too.
    EXPECT(drawn_row({ -1, 0, 2, 1 }, { 0, 0, 4, 1 }) == (Array { false, false, true, true, false, false, false, false }));
    // Nothing is drawn from beside the picture.
    EXPECT(drawn_row({ 2, 0, 2, 1 }, { 0, 0, 2, 1 }) == (Array { false, false, false, false, false, false, false, false }));
    EXPECT(drawn_row({ AK::NaN<float>, 0, 2, 1 }, { 0, 0, 2, 1 }) == (Array { false, false, false, false, false, false, false, false }));
}

#ifdef AK_OS_MACOS
TEST_CASE(a_webgl_canvas_drawn_into_a_2d_canvas_is_read_before_its_next_frame)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    Compositor::CanvasSurfaceRegistry canvas_surface_registry;
    Compositor::CanvasHost host(context, canvas_surface_registry);
    Compositing::CanvasId const webgl_canvas { 1 };
    Compositing::CanvasId const canvas_2d { 2 };
    VERIFY(host.create_webgl_context(webgl_canvas, Compositing::WebGL::WebGLVersion::WebGL2, {}, { 1, 1 }));
    VERIFY(host.create_2d_context(canvas_2d, { 1, 1 }, true, false, {}));

    // WebGL draws into its color buffers outside Skia, and moves on to the next buffer with each frame.
    u32 const gl_framebuffer = 0x8D40;
    u32 const gl_color_buffer_bit = 0x4000;
    auto gl_function = [](char const* name) { return const_cast<void*>(Compositor::OpenGLContext::address_of_function(name)); };
    auto present_webgl_frame = [&](Gfx::Color color) {
        auto& gl_context = host.webgl_context(webgl_canvas);
        gl_context.make_current();
        reinterpret_cast<void (*)(u32, u32)>(gl_function("glBindFramebuffer"))(gl_framebuffer, gl_context.default_framebuffer());
        reinterpret_cast<void (*)(float, float, float, float)>(gl_function("glClearColor"))(color.red() / 255.f, color.green() / 255.f, color.blue() / 255.f, 1);
        reinterpret_cast<void (*)(u32)>(gl_function("glClear"))(gl_color_buffer_bit);
        host.present_webgl_context(webgl_canvas, false, false);
    };
    present_webgl_frame(Gfx::Color::Red);

    Compositing::RegisteredImageFrames image_frames;
    Compositing::RustFFI::FfiImageSource source {};
    source.kind = Compositing::RustFFI::ImageSourceKind::Canvas;
    auto& painter = host.begin_2d_painting(canvas_2d, image_frames);
    source.surface = const_cast<Gfx::PaintingSurface*>(host.surface_drawn_into_painted_2d_context(webgl_canvas));
    draw_image(painter, source, { 0, 0, 1, 1 }, { 0, 0, 1, 1 }, Gfx::ScalingMode::NearestNeighbor);
    EXPECT(host.end_2d_painting_reporting_whether_it_read_gpu_pixels_that_change_outside_skia());
    host.flush_2d_contexts({ &canvas_2d, 1 });
    for (int frame = 0; frame < 4; ++frame)
        present_webgl_frame(Gfx::Color::Green);

    u32 pixel = 0;
    VERIFY(host.read_back_canvas_2d_pixels(canvas_2d, { 0, 0, 1, 1 }, Gfx::AlphaType::Premultiplied, {}, { reinterpret_cast<u8*>(&pixel), sizeof(pixel) }).has_value());
    EXPECT_EQ(Gfx::Color::from_bgra(pixel), Gfx::Color(Gfx::Color::Red));
}
#endif
