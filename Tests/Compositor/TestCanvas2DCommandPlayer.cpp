/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/Canvas2DCommandPlayer.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibTest/TestCase.h>
#include <core/SkBitmap.h>
#include <core/SkImage.h>

TEST_CASE(drawing_strips_of_one_image_reuses_its_gpu_texture)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    auto source = MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 512, 512 }));
    auto frame = MUST(Gfx::DecodedImageFrame::create(*source));
    Compositor::Canvas2DCommandPlayer::Resolvers resolvers;
    resolvers.image_frame = [&](u64) { return &frame; };
    auto surface = MUST(Gfx::PaintingSurface::try_create_with_size({ 2, 1 }, frame.format(), frame.alpha_type(), context));
    Compositor::Canvas2DCommandPlayer player(move(surface), {}, move(resolvers));

    Compositing::Canvas2DDrawImageFrame draw {};
    draw.frame_id = Compositing::ImageFrameResourceId { frame.id() };
    draw.scaling_mode = Gfx::ScalingMode::BilinearMipmap;
    draw.compositing.global_alpha = 1;
    draw.compositing.compositing_and_blending_operator = Gfx::CompositingAndBlendingOperator::SourceOver;
    auto cache_bytes_after_drawing_strip = [&](float x) {
        draw.src_rect = { x, 0, 1, static_cast<float>(frame.height()) };
        draw.dst_rect = { x, 0, 1, 1 };
        player.play_command(draw.command_type, { &draw, sizeof(draw) });
        return context->resource_cache_bytes();
    };

    auto before = context->resource_cache_bytes();
    auto after_first_strip = cache_bytes_after_drawing_strip(0);
    EXPECT(after_first_strip > before);
    EXPECT(cache_bytes_after_drawing_strip(1) < after_first_strip + frame.size_in_bytes());
}

TEST_CASE(a_video_frame_is_drawn_from_its_picture_alone)
{
    // The image is a row of four red pixels, of which the picture is the first two.
    SkBitmap pixels;
    VERIFY(pixels.tryAllocPixels(SkImageInfo::Make(4, 1, kBGRA_8888_SkColorType, kPremul_SkAlphaType)));
    pixels.eraseColor(SK_ColorRED);
    pixels.setImmutable();
    auto image = pixels.asImage();

    Compositor::Canvas2DCommandPlayer::Resolvers resolvers;
    resolvers.video_frame_image = [&](u64, u64, Gfx::IntSize& picture_size) {
        picture_size = { 2, 1 };
        return image;
    };
    auto surface = MUST(Gfx::PaintingSurface::try_create_with_size({ 8, 1 }, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, nullptr));
    auto player = make<Compositor::Canvas2DCommandPlayer>(move(surface), Gfx::ColorSpace {}, move(resolvers));

    Compositing::Canvas2DDrawVideoFrame draw {};
    draw.scaling_mode = Gfx::ScalingMode::NearestNeighbor;
    draw.compositing.global_alpha = 1;
    draw.compositing.compositing_and_blending_operator = Gfx::CompositingAndBlendingOperator::SourceOver;
    auto drawn_row = [&](Gfx::FloatRect src_rect, Gfx::FloatRect dst_rect) {
        player->clear(Gfx::Color::Transparent);
        draw.src_rect = src_rect;
        draw.dst_rect = dst_rect;
        player->play_command(draw.command_type, { &draw, sizeof(draw) });
        auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 8, 1 }));
        player->surface()->read_pixels(*bitmap);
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
TEST_CASE(a_canvas_drawn_outside_skia_is_read_before_its_next_frame)
{
    auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!context) {
        warnln("No GPU backend available, skipping");
        return;
    }

    // The source's pixels are written straight into its shared memory, as WebGL draws into its own.
    auto buffer = Gfx::SharedImageBuffer::create({ 1, 1 });
    auto source = MUST(Gfx::PaintingSurface::create_from_shared_image_buffer(buffer, *context));
    buffer.bitmap()->set_pixel(0, 0, Gfx::Color::Red);

    Compositor::Canvas2DCommandPlayer::Resolvers resolvers;
    resolvers.canvas_surface = [&](u64) {
        return Compositor::Canvas2DCommandPlayer::CanvasSource { .surface = source.ptr(), .is_drawn_outside_skia = true };
    };
    auto player = MUST(Compositor::Canvas2DCommandPlayer::create(context, { 1, 1 }, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, {}, move(resolvers)));

    Compositing::Canvas2DDrawCanvas draw {};
    draw.src_rect = { 0, 0, 1, 1 };
    draw.dst_rect = { 0, 0, 1, 1 };
    draw.scaling_mode = Gfx::ScalingMode::NearestNeighbor;
    draw.compositing.global_alpha = 1;
    draw.compositing.compositing_and_blending_operator = Gfx::CompositingAndBlendingOperator::SourceOver;
    player->play_command(draw.command_type, { &draw, sizeof(draw) });
    buffer.bitmap()->set_pixel(0, 0, Gfx::Color::Green);

    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 1, 1 }));
    player->surface()->read_pixels(*bitmap);
    EXPECT_EQ(bitmap->get_pixel(0, 0), Gfx::Color::Red);
}
#endif
