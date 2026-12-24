/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/BitmapExport.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <core/SkCanvas.h>
#include <core/SkImage.h>

// NB: GPU canvases share the compositor's Skia context.
struct Gfx::DecodedImageFrameRasterizerData final : public Gfx::RasterizerData {
    sk_sp<SkImage> raster_image;
    sk_sp<SkImage> gpu_image;
};

namespace Compositor {

sk_sp<SkImage> image_of_canvas_image_frame(Gfx::DecodedImageFrame const& frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto& images = frame.identity().rasterizer_data().get([] { return make<Gfx::DecodedImageFrameRasterizerData>(); });
    auto& cached_image = skia_backend_context ? images.gpu_image : images.raster_image;
    if (cached_image)
        return cached_image;

    if (skia_backend_context) {
        if (auto texture_image = Gfx::sk_texture_image_sharing_pixels_of_decoded_image_frame(frame, *skia_backend_context)) {
            cached_image = texture_image;
            return texture_image;
        }
    }

    auto image = Gfx::sk_image_adopting_bitmap(frame.bitmap_sharing_pixels(), frame.color_space());
    cached_image = Gfx::tone_mapped_image(frame.color_space(), move(image), skia_backend_context ? skia_backend_context->sk_context() : nullptr);
    return cached_image;
}

Gfx::Font const* CanvasHost::Canvas2DPainterResources::font(Compositing::FontResourceId id) const
{
    return m_host.m_canvas_2d_resources ? m_host.m_canvas_2d_resources->fonts.get(id.value()).value_or(nullptr) : nullptr;
}

Compositing::RegisteredImageFrame const* CanvasHost::Canvas2DPainterResources::image_frame(Compositing::ImageFrameResourceId id) const
{
    return m_host.m_canvas_2d_resources ? m_host.m_canvas_2d_resources->image_frames.get(id.value()).value_or(nullptr) : nullptr;
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_image_frame(Compositing::RegisteredImageFrame const& image_frame, Compositing::ImageFrameResourceId) const
{
    if (!image_frame.frame().has_value())
        return nullptr;
    return image_of_canvas_image_frame(*image_frame.frame(), m_skia_backend_context);
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_canvas(Gfx::PaintingSurface const& surface) const
{
    return surface.sk_image_snapshot<sk_sp<SkImage>>();
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_video_frame(Media::VideoSinkHandle handle, LadybirdMediaRustVideoFrame const* frame, Gfx::IntSize& picture_size) const
{
    return m_host.held_video_frame_image(handle, frame, m_skia_backend_context, picture_size);
}

struct CanvasHost::VideoFrameImage {
    AK_ALLOC_WITH_KMALLOC;

    // Kept until replaced, since the GPU samples the image after the commands are played.
    RetainedVideoFrame frame;
    sk_sp<SkImage> image_on_gpu;
    // NB: A canvas that draws in memory does not read back image_on_gpu instead: Skia caches readbacks by image ID,
    //     and the image of a video surface keeps its ID while the surface shows new frames.
    sk_sp<SkImage> image_in_memory;
};

CanvasHost::CanvasHost(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, Compositing::RegisteredImageFrames const& registered_image_frames)
    : m_skia_backend_context(move(skia_backend_context))
    , m_registered_image_frames(registered_image_frames)
{
}

CanvasHost::~CanvasHost() = default;

bool CanvasHost::create_webgl_context(Compositing::CanvasId canvas_id, OpenGLContext::WebGLVersion version, OpenGLContext::DrawingBufferOptions options, Gfx::IntSize size)
{
    auto gl_context = OpenGLContext::create(m_skia_backend_context, version, options);
    if (!gl_context)
        return false;
    gl_context->set_size(size);
    m_webgl_contexts.set(canvas_id, gl_context.release_nonnull());
    return true;
}

void CanvasHost::destroy_webgl_context(Compositing::CanvasId canvas_id)
{
    m_webgl_contexts.remove(canvas_id);
}

bool CanvasHost::describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription> const& fonts, Compositing::RegisteredTypefaces const& registered_typefaces)
{
    if (!m_described_canvas_2d_fonts.add_described_fonts_made_of_registered_typefaces(fonts, registered_typefaces))
        return false;
    Vector<u64> described_font_ids;
    described_font_ids.ensure_capacity(fonts.size());
    for (auto const& font : fonts)
        described_font_ids.unchecked_append(font.id.value());
    (void)m_described_canvas_2d_fonts.retain_only(described_font_ids);
    return true;
}

NonnullOwnPtr<Canvas2DResources> CanvasHost::keep_canvas_2d_resources(ReadonlySpan<u64> font_ids, ReadonlySpan<u64> image_frame_ids, size_t* image_frame_sizes) const
{
    auto resources = make<Canvas2DResources>();
    for (auto id : font_ids) {
        if (Compositing::FontResourceId font_id { id }; m_described_canvas_2d_fonts.contains(font_id))
            resources->fonts.set(id, m_described_canvas_2d_fonts.font(font_id));
    }
    for (size_t i = 0; i < image_frame_ids.size(); ++i) {
        auto id = image_frame_ids[i];
        auto registered_image_frame = m_registered_image_frames.image_frame(Compositing::ImageFrameResourceId { id });
        if (!registered_image_frame || !registered_image_frame->frame().has_value())
            continue;
        image_frame_sizes[i] = registered_image_frame->frame()->size_in_bytes();
        resources->image_frames.set(id, registered_image_frame.release_nonnull());
    }
    return resources;
}

NonnullOwnPtr<SkiaPainter> CanvasHost::create_2d_painter(Gfx::PaintingSurface& surface)
{
    Compositing::RustFFI::CanvasAtStart whole_canvas { .matrix = Gfx::FloatMatrix4x4::identity(), .clip_bounds = surface.rect(), .allows_lcd_text = false };
    auto& painter_resources = surface.skia_backend_context() ? m_painter_resources_on_gpu : m_painter_resources_in_memory;
    return make<SkiaPainter>(surface, whole_canvas, painter_resources, PainterOptions { .colors_are_in_surface_color_space = true, .draws_text_unhinted_and_uncached = true });
}

void CanvasHost::write_image_frame(Gfx::PaintingSurface& surface, Compositing::ImageFrameResourceId id, Gfx::IntPoint position) const
{
    auto const* image_frame = m_painter_resources_in_memory.image_frame(id);
    if (!image_frame || !image_frame->frame().has_value())
        return;
    auto const& frame = *image_frame->frame();
    surface.write_from_bitmap(*frame.bitmap_sharing_pixels(), position, frame.color_space());
}

static ErrorOr<NonnullRefPtr<Gfx::Bitmap>> bitmap_over_pixels(Gfx::AlphaType alpha_type, Gfx::IntSize size, void* pixels)
{
    auto format = alpha_type == Gfx::AlphaType::Unpremultiplied ? Gfx::BitmapFormat::RGBA8888 : Gfx::BitmapFormat::BGRA8888;
    return Gfx::Bitmap::create_wrapper(format, alpha_type, size, static_cast<size_t>(size.width()) * sizeof(u32), pixels);
}

void CanvasHost::write_pixels_into(Gfx::PaintingSurface& surface, ReadonlySpan<u32> pixels, Gfx::IntPoint position, Gfx::IntSize size, Gfx::ColorSpace const& color_space)
{
    auto bitmap = bitmap_over_pixels(Gfx::AlphaType::Unpremultiplied, size, const_cast<u32*>(pixels.data()));
    if (bitmap.is_error())
        return;
    surface.write_from_bitmap(*bitmap.value(), position, color_space);
}

sk_sp<SkImage> CanvasHost::held_video_frame_image(Media::VideoSinkHandle handle, LadybirdMediaRustVideoFrame const* held_frame, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context_of_canvas, Gfx::IntSize& picture_size)
{
    auto* video_frame_image = m_video_frame_images.get(handle).value_or(nullptr);
    if (!video_frame_image || video_frame_image->frame.borrowed_for_rust() != held_frame) {
        auto new_video_frame_image = make<VideoFrameImage>(RetainedVideoFrame::retain(held_frame), sk_sp<SkImage> {}, sk_sp<SkImage> {});
        video_frame_image = new_video_frame_image.ptr();
        m_video_frame_images.set(handle, move(new_video_frame_image));
    }
    auto const& frame = video_frame_image->frame.view();
    picture_size = size_of(frame);

    if (!skia_backend_context_of_canvas) {
        if (!video_frame_image->image_in_memory)
            video_frame_image->image_in_memory = sk_image_in_memory_from_video_frame(frame, m_skia_backend_context);
        return video_frame_image->image_in_memory;
    }

    if (!video_frame_image->image_on_gpu) {
        video_frame_image->image_on_gpu = sk_image_from_video_frame(frame, skia_backend_context_of_canvas);
        if (video_frame_image->image_on_gpu)
            m_took_up_video_frame_on_gpu = true;
    }
    return video_frame_image->image_on_gpu;
}

void CanvasHost::forget_video_sink(Media::VideoSinkHandle handle)
{
    m_video_frame_images.remove(handle);
}

Optional<Gfx::IntSize> CanvasHost::webgl_drawing_buffer_size(Compositing::CanvasId canvas_id)
{
    auto gl_context = m_webgl_contexts.get(canvas_id);
    if (!gl_context.has_value())
        return {};
    return (*gl_context)->size();
}

OpenGLContext& CanvasHost::webgl_context(Compositing::CanvasId canvas_id)
{
    auto gl_context = m_webgl_contexts.get(canvas_id);
    VERIFY(gl_context.has_value());
    return **gl_context;
}

RustFFI::PresentOutcome CanvasHost::present_webgl_context(Compositing::CanvasId canvas_id, bool preserve_drawing_buffer, bool show_presented_frame, RustFFI::FfiCanvasSurface& shown_surface)
{
    auto& gl_context = webgl_context(canvas_id);
    auto outcome = RustFFI::PresentOutcome::ShowedPresentedFrame;
    auto surface = show_presented_frame ? gl_context.presented_surface() : nullptr;
    if (!surface) {
        gl_context.present_drawing_buffer(preserve_drawing_buffer);
        surface = gl_context.presented_surface();
        if (!surface)
            return RustFFI::PresentOutcome::NoDrawingBuffer;
        outcome = RustFFI::PresentOutcome::Presented;
    }
    // The color buffers of the context keep the surfaces alive.
    shown_surface.painting_surface = surface.ptr();
    if (auto presentable_surface = gl_context.presented_presentable_surface(); presentable_surface && &presentable_surface->painting_surface() == surface.ptr())
        shown_surface.presentable_surface = presentable_surface.ptr();
    return outcome;
}

Optional<Gfx::IntSize> CanvasHost::read_back_webgl_drawing_buffer(Compositing::CanvasId canvas_id, bool from_presented_frame, Gfx::IntRect rect, Bytes pixels)
{
    auto& gl_context = webgl_context(canvas_id);
    gl_context.make_current();
    gl_context.flush_drawing_buffer();
    auto surface = from_presented_frame ? gl_context.presented_surface() : gl_context.drawing_buffer_surface();
    if (!surface)
        return {};
    return read_back_surface_into(*surface, rect, Gfx::AlphaType::Premultiplied, {}, pixels);
}

RustFFI::FfiImageConversionOutcome CanvasHost::convert_image_for_webgl_upload(RustFFI::FfiImageSource source, Gfx::ExportFormat format, int export_flags, Gfx::BitmapExportResult& out_pixels) const
{
    Optional<BitmapInColorSpace> bitmap;
    if (source.canvas_2d_surface) {
        auto canvas_bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, source.canvas_2d_surface->size());
        if (canvas_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        source.canvas_2d_surface->read_into_bitmap(*canvas_bitmap.value());
        bitmap = BitmapInColorSpace { canvas_bitmap.release_value(), {} };
    } else if (!source.is_held_video_frame) {
        auto image_frame = m_registered_image_frames.image_frame(source.image_frame_id);
        if (!image_frame || !image_frame->frame().has_value())
            return RustFFI::FfiImageConversionOutcome::UnknownImageFrame;
        bitmap = BitmapInColorSpace { image_frame->frame()->bitmap_sharing_pixels(), image_frame->frame()->color_space() };
    } else if (source.video_frame) {
        VideoFrameView video_frame;
        ladybird_media_rust_video_frame_view(source.video_frame, &video_frame);
        auto video_bitmap = bitmap_from_video_frame(video_frame, m_skia_backend_context);
        if (video_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        bitmap = video_bitmap.release_value();
    } else {
        auto missing_frame_bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 });
        if (missing_frame_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        bitmap = BitmapInColorSpace { missing_frame_bitmap.release_value(), {} };
    }

    auto pixels = Gfx::export_bitmap_to_byte_buffer(*bitmap->bitmap, bitmap->color_space, format, export_flags);
    if (pixels.is_error())
        return RustFFI::FfiImageConversionOutcome::Failed;
    out_pixels = pixels.release_value();
    return RustFFI::FfiImageConversionOutcome::Converted;
}

Optional<Gfx::IntSize> CanvasHost::read_back_surface_into(Gfx::PaintingSurface& surface, Gfx::IntRect rect, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space, Bytes pixels)
{
    auto clipped_rect = rect.intersected(surface.rect());
    if (clipped_rect.is_empty())
        return {};
    auto pitch = static_cast<size_t>(clipped_rect.width()) * sizeof(u32);
    if (pitch * static_cast<size_t>(clipped_rect.height()) > pixels.size())
        return {};

    auto bitmap = bitmap_over_pixels(alpha_type, clipped_rect.size(), pixels.data());
    if (bitmap.is_error())
        return {};
    surface.flush();
    surface.read_into_bitmap(*bitmap.value(), clipped_rect.location(), color_space);
    return clipped_rect.size();
}

Optional<Gfx::IntSize> CanvasHost::read_image_frame_into(Gfx::DecodedImageFrame const& frame, Bytes pixels)
{
    auto size = frame.size();
    if (size.is_empty())
        return {};
    auto pitch = static_cast<size_t>(size.width()) * sizeof(u32);
    if (pitch * static_cast<size_t>(size.height()) > pixels.size())
        return {};
    auto image = image_of_canvas_image_frame(frame, nullptr);
    auto image_info = SkImageInfo::Make(size.width(), size.height(), kBGRA_8888_SkColorType, kPremul_SkAlphaType, SkColorSpace::MakeSRGB());
    if (!image || !image->readPixels(nullptr, image_info, pixels.data(), pitch, 0, 0))
        return {};
    return size;
}

}
