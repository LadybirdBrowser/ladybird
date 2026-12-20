/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/BitmapExport.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <Compositor/VideoFrameHolds.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCompositing/CanvasColorSpace.h>
#include <LibCompositing/CanvasSize.h>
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

    cached_image = Gfx::sk_image_adopting_bitmap(frame.bitmap_sharing_pixels(), frame.color_space());
    return cached_image;
}

Gfx::Font const* CanvasHost::Canvas2DPainterResources::font(Compositing::FontResourceId id) const
{
    return m_host.m_described_canvas_2d_fonts.contains(id) ? &m_host.m_described_canvas_2d_fonts.font(id) : nullptr;
}

Compositing::RegisteredImageFrame const* CanvasHost::Canvas2DPainterResources::image_frame(Compositing::ImageFrameResourceId id) const
{
    return m_host.m_image_frames_registered_while_painting ? m_host.m_image_frames_registered_while_painting->image_frame(id).ptr() : nullptr;
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_image_frame(Compositing::RegisteredImageFrame const& image_frame, Compositing::ImageFrameResourceId) const
{
    return image_of_canvas_image_frame(image_frame.frame(), m_skia_backend_context);
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_canvas(Compositing::CanvasId id) const
{
    // A 2D source resolves to its live draw surface: the shared command
    // stream replays in recording order, so at this point the surface holds
    // exactly the commands recorded before the referencing DrawCanvas.
    auto* context = m_host.context(id);
    if (!context)
        return nullptr;
    if (auto* canvas_context = context->get_pointer<Canvas2DContext>())
        return canvas_context->draw_surface->sk_image_snapshot<sk_sp<SkImage>>();
    // WebGL sources are presented separately and resolve via the registry.
    auto const* surface = m_host.m_canvas_surface_registry.canvas_surface(m_host.m_canvas_surface_owner_id, id);
    if (!surface)
        return nullptr;
    // WebGL draws into its surfaces outside Skia, which then can't order a later frame after a draw that reads one.
    if (m_skia_backend_context)
        m_host.m_painting_read_gpu_pixels_that_change_outside_skia = true;
    return surface->sk_image_snapshot<sk_sp<SkImage>>();
}

sk_sp<SkImage> CanvasHost::Canvas2DPainterResources::image_of_held_video_frame(Media::VideoSinkHandle handle, u64 generation, Gfx::IntSize& picture_size) const
{
    return m_host.held_video_frame_image(handle, generation, m_skia_backend_context, picture_size);
}

struct CanvasHost::VideoFrameImage {
    AK_ALLOC_WITH_KMALLOC;

    u64 generation { 0 };
    // Kept until replaced, since the GPU samples the image after the commands are played.
    RetainedVideoFrame frame;
    sk_sp<SkImage> image_on_gpu;
    // NB: A canvas that draws in memory does not read back image_on_gpu instead: Skia caches readbacks by image ID,
    //     and the image of a video surface keeps its ID while the surface shows new frames.
    sk_sp<SkImage> image_in_memory;
};

CanvasHost::CanvasHost(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, CanvasSurfaceRegistry& canvas_surface_registry, VideoFrameHolds const& video_frame_holds)
    : m_skia_backend_context(move(skia_backend_context))
    , m_canvas_surface_registry(canvas_surface_registry)
    , m_canvas_surface_owner_id(canvas_surface_registry.allocate_owner_id())
    , m_video_frame_holds(video_frame_holds)
{
}

CanvasHost::~CanvasHost()
{
    for (auto canvas_id : m_contexts.keys())
        m_canvas_surface_registry.remove_canvas_surface(canvas_id);
}

// The pool keeps a surface that the window server shows, or that a frame takes to it, as it is.
static ErrorOr<NonnullRefPtr<PresentableSurface>> present_into_surface_of_pool(PresentableSurfacePool& pool, Gfx::PaintingSurface& source, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto surface = TRY(pool.surface_for_next_content(source.size(), skia_backend_context));
    surface->painting_surface().copy_from_surface(source);
    return surface;
}

bool CanvasHost::create_2d_context(Compositing::CanvasId canvas_id, Gfx::IntSize size, bool alpha, bool will_read_frequently, Gfx::ColorSpace const& color_space)
{
    if (!Compositing::is_valid_canvas_2d_size(size))
        return false;

    // https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-will-read-frequently
    // "When a CanvasSettings object's will read frequently is true, the user agent may optimize the canvas for
    //  readback operations."
    // NB: The canvas then draws in memory, where a readback copies its pixels instead of waiting for the GPU.
    auto skia_backend_context_of_canvas = will_read_frequently ? nullptr : m_skia_backend_context;
    auto format = alpha ? Gfx::BitmapFormat::BGRA8888 : Gfx::BitmapFormat::BGRx8888;
    auto draw_surface_or_error = Gfx::PaintingSurface::try_create_with_size(size, format, Gfx::AlphaType::Premultiplied, skia_backend_context_of_canvas, color_space);
    // NB: Memory for a canvas of a size that passed the check above can still run out.
    if (draw_surface_or_error.is_error()) {
        dbgln("Unable to create a {}x{} 2D canvas context: {}", size.width(), size.height(), draw_surface_or_error.error());
        return false;
    }
    auto draw_surface = draw_surface_or_error.release_value();

    // https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-settings:concept-canvas-alpha
    // "Thus, the bitmap of such a context starts off as opaque black instead of transparent black"
    // AD-HOC: Skia hands out a fully transparent surface by default; only clear when alpha is disabled.
    if (!alpha)
        draw_surface->canvas().clear(SK_ColorBLACK);

    Compositing::RustFFI::CanvasAtStart whole_canvas { .matrix = Gfx::FloatMatrix4x4::identity(), .clip_bounds = draw_surface->rect(), .allows_lcd_text = false };
    auto& painter_resources = will_read_frequently ? m_painter_resources_in_memory : m_painter_resources_on_gpu;
    Canvas2DContext context {
        .draw_surface = draw_surface,
        .color_space = color_space,
        .painter = make<SkiaPainter>(*draw_surface, whole_canvas, painter_resources, PainterOptions { .colors_are_in_surface_color_space = true, .draws_text_unhinted_and_uncached = true }),
        .presented_surfaces = {},
        .presented_surface = draw_surface,
    };
    if (will_read_frequently) {
        // NB: A canvas that draws in memory still presents onto the GPU, if there is one. A present then uploads it
        //     once, instead of every composited frame uploading a fresh snapshot of it.
        if (!present_copy_of_2d_context(canvas_id, context, true))
            return false;
    } else {
        m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, move(draw_surface));
    }
    m_contexts.set(canvas_id, move(context));
    return true;
}

bool CanvasHost::create_webgl_context(Compositing::CanvasId canvas_id, OpenGLContext::WebGLVersion version, OpenGLContext::DrawingBufferOptions options, Gfx::IntSize size)
{
    auto gl_context = OpenGLContext::create(m_skia_backend_context, version, options);
    if (!gl_context)
        return false;
    gl_context->set_size(size);
    m_contexts.set(canvas_id, gl_context.release_nonnull());
    return true;
}

void CanvasHost::destroy_2d_context(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    VERIFY(context && context->has<Canvas2DContext>());
    m_contexts.remove(canvas_id);
    m_canvas_surface_registry.remove_canvas_surface(canvas_id);
}

void CanvasHost::destroy_webgl_context(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    if (!context || !context->has<WebGLContext>())
        return;
    m_contexts.remove(canvas_id);
    m_canvas_surface_registry.remove_canvas_surface(canvas_id);
}

CanvasHost::Context* CanvasHost::context(Compositing::CanvasId canvas_id)
{
    auto it = m_contexts.find(canvas_id);
    if (it == m_contexts.end())
        return nullptr;
    return &it->value;
}

CanvasHost::Canvas2DContext& CanvasHost::canvas_2d_context(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    VERIFY(context);
    return context->get<Canvas2DContext>();
}

bool CanvasHost::Canvas2DContext::is_double_buffered() const
{
    return presented_surface != draw_surface;
}

bool CanvasHost::present_copy_of_2d_context(Compositing::CanvasId canvas_id, Canvas2DContext& context, bool content_is_new)
{
    auto presented_surface_or_error = present_into_surface_of_pool(context.presented_surfaces, context.draw_surface, m_skia_backend_context);
    // The canvas goes on showing what it showed before, and presents again with its next commands.
    if (presented_surface_or_error.is_error()) {
        dbgln("Unable to present a 2D canvas context: {}", presented_surface_or_error.error());
        return false;
    }
    auto presented_surface = presented_surface_or_error.release_value();
    if (content_is_new)
        m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, *presented_surface);
    else
        m_canvas_surface_registry.move_canvas_content_to_surface(m_canvas_surface_owner_id, canvas_id, *presented_surface);
    context.presented_surface = presented_surface->painting_surface();
    return true;
}

bool CanvasHost::try_present_2d_context(Compositing::CanvasId canvas_id)
{
    auto& context = canvas_2d_context(canvas_id);
    if (context.is_double_buffered())
        return present_copy_of_2d_context(canvas_id, context, true);
    // The surface the canvas shows already holds the new content.
    m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, context.draw_surface);
    return true;
}

bool CanvasHost::try_stop_double_buffering_2d_context(Compositing::CanvasId canvas_id)
{
    auto& context = canvas_2d_context(canvas_id);
    auto draw_surface = context.draw_surface;
    // NB: A canvas that draws in memory presents onto the GPU, where frames draw it without uploading it again.
    if (draw_surface->skia_backend_context() != m_skia_backend_context)
        return false;
    m_canvas_surface_registry.move_canvas_content_to_surface(m_canvas_surface_owner_id, canvas_id, draw_surface);
    context.presented_surface = move(draw_surface);
    context.presented_surfaces = {};
    return true;
}

bool CanvasHost::try_resume_double_buffering_2d_context(Compositing::CanvasId canvas_id)
{
    return present_copy_of_2d_context(canvas_id, canvas_2d_context(canvas_id), false);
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

SkiaPainter& CanvasHost::begin_2d_painting(Compositing::CanvasId canvas_id, Compositing::RegisteredImageFrames const& registered_image_frames)
{
    VERIFY(!m_image_frames_registered_while_painting);
    m_image_frames_registered_while_painting = &registered_image_frames;
    m_painted_2d_context = &canvas_2d_context(canvas_id);
    m_painting_read_gpu_pixels_that_change_outside_skia = false;
    return *m_painted_2d_context->painter;
}

void CanvasHost::clear_painted_2d_context(Gfx::Color color)
{
    auto& surface = *m_painted_2d_context->draw_surface;
    auto size = surface.size();
    if (size.is_empty())
        return;

    static constexpr int max_strip_height = 64;
    auto strip_height = min(size.height(), max_strip_height);
    auto strip_or_error = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { size.width(), strip_height });
    if (strip_or_error.is_error())
        return;
    auto strip = strip_or_error.release_value();
    auto alpha = color.alpha();
    auto premultiply = [alpha](u8 channel) { return static_cast<u8>((channel * alpha + 127) / 255); };
    auto pixel = Gfx::Color(premultiply(color.red()), premultiply(color.green()), premultiply(color.blue()), alpha).value();
    for (int y = 0; y < strip_height; ++y) {
        auto* scanline = strip->scanline(y);
        for (int x = 0; x < size.width(); ++x)
            scanline[x] = pixel;
    }

    for (int y = 0; y < size.height(); y += strip_height)
        surface.write_from_bitmap(*strip, { 0, y }, m_painted_2d_context->color_space);
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-putimagedata
void CanvasHost::put_image_frame_into_painted_2d_context(Compositing::ImageFrameResourceId id, Gfx::IntPoint position)
{
    // NB: putImageData() sets the pixels of the output bitmap, so they are written to the surface directly, without
    //     the current transformation matrix, the clipping region, or compositing.
    auto image_frame = m_image_frames_registered_while_painting->image_frame(id);
    if (!image_frame)
        return;
    auto const& frame = image_frame->frame();
    m_painted_2d_context->draw_surface->write_from_bitmap(*frame.bitmap_sharing_pixels(), position, frame.color_space());
}

void CanvasHost::put_pixels_into_painted_2d_context(ReadonlySpan<u32> pixels, Gfx::IntPoint position, Gfx::IntSize size, Compositing::Canvas2DColorSpace color_space)
{
    auto bitmap = Gfx::Bitmap::create_wrapper(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, size,
        static_cast<size_t>(size.width()) * sizeof(u32), const_cast<u32*>(pixels.data()));
    if (bitmap.is_error())
        return;
    auto gfx_color_space = Compositing::gfx_color_space_for(static_cast<Web::Bindings::PredefinedColorSpace>(to_underlying(color_space)));
    m_painted_2d_context->draw_surface->write_from_bitmap(*bitmap.release_value(), position, gfx_color_space);
}

bool CanvasHost::end_2d_painting_reporting_whether_it_read_gpu_pixels_that_change_outside_skia()
{
    m_image_frames_registered_while_painting = nullptr;
    m_painted_2d_context = nullptr;
    return m_painting_read_gpu_pixels_that_change_outside_skia;
}

void CanvasHost::flush_2d_contexts(ReadonlySpan<Compositing::CanvasId> canvas_ids)
{
    if (!m_skia_backend_context)
        return;
    for (auto canvas_id : canvas_ids)
        m_skia_backend_context->flush_and_submit(canvas_2d_context(canvas_id).draw_surface);
}

sk_sp<SkImage> CanvasHost::held_video_frame_image(Media::VideoSinkHandle handle, u64 generation, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context_of_canvas, Gfx::IntSize& picture_size)
{
    auto* video_frame_image = m_video_frame_images.get(handle).value_or(nullptr);
    if (!video_frame_image || video_frame_image->generation != generation) {
        auto frame = m_video_frame_holds.held_frame(handle, generation);
        if (!frame.has_value())
            return nullptr;
        auto new_video_frame_image = make<VideoFrameImage>(generation, frame.release_value(), sk_sp<SkImage> {}, sk_sp<SkImage> {});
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
            m_painting_read_gpu_pixels_that_change_outside_skia = true;
    }
    return video_frame_image->image_on_gpu;
}

void CanvasHost::forget_video_sink(Media::VideoSinkHandle handle)
{
    m_video_frame_images.remove(handle);
}

Optional<Gfx::IntSize> CanvasHost::webgl_drawing_buffer_size(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    if (!context || !context->has<WebGLContext>())
        return {};
    return context->get<WebGLContext>()->size();
}

OpenGLContext& CanvasHost::webgl_context(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    VERIFY(context);
    return *context->get<WebGLContext>();
}

RustFFI::PresentOutcome CanvasHost::present_webgl_context(Compositing::CanvasId canvas_id, bool preserve_drawing_buffer, bool show_presented_frame)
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
    if (auto presentable_surface = gl_context.presented_presentable_surface(); presentable_surface && &presentable_surface->painting_surface() == surface.ptr())
        m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, *presentable_surface);
    else
        m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, surface.release_nonnull());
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

Optional<RetainedVideoFrame> CanvasHost::held_video_frame(Media::VideoSinkHandle handle, u64 generation) const
{
    return m_video_frame_holds.held_frame(handle, generation);
}

RustFFI::FfiImageConversionOutcome CanvasHost::convert_image_for_webgl_upload(RustFFI::FfiImageSource source, Compositing::RegisteredImageFrames const& registered_image_frames, Gfx::ExportFormat format, int export_flags, Optional<Gfx::IntSize> target_size, Gfx::BitmapExportResult& out_pixels) const
{
    Optional<BitmapInColorSpace> bitmap;
    if (source.is_canvas_2d) {
        auto surface = canvas_2d_surface(Compositing::CanvasId { source.id });
        if (!surface)
            return RustFFI::FfiImageConversionOutcome::Failed;
        auto canvas_bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, surface->size());
        if (canvas_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        surface->read_into_bitmap(*canvas_bitmap.value());
        bitmap = BitmapInColorSpace { canvas_bitmap.release_value(), {} };
    } else if (!source.is_held_video_frame) {
        auto image_frame = registered_image_frames.image_frame(Compositing::ImageFrameResourceId { source.id });
        if (!image_frame)
            return RustFFI::FfiImageConversionOutcome::UnknownImageFrame;
        bitmap = BitmapInColorSpace { image_frame->frame().bitmap_sharing_pixels(), image_frame->frame().color_space() };
    } else if (auto video_frame = held_video_frame(Media::VideoSinkHandle { source.id }, source.generation); video_frame.has_value()) {
        auto video_bitmap = bitmap_from_video_frame(video_frame.value().view(), m_skia_backend_context);
        if (video_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        bitmap = video_bitmap.release_value();
    } else {
        auto missing_frame_bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 });
        if (missing_frame_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        bitmap = BitmapInColorSpace { missing_frame_bitmap.release_value(), {} };
    }

    Optional<int> target_width;
    Optional<int> target_height;
    if (target_size.has_value()) {
        target_width = target_size->width();
        target_height = target_size->height();
    }
    auto pixels = Gfx::export_bitmap_to_byte_buffer(*bitmap->bitmap, bitmap->color_space, format, export_flags, target_width, target_height);
    if (pixels.is_error())
        return RustFFI::FfiImageConversionOutcome::Failed;
    out_pixels = pixels.release_value();
    return RustFFI::FfiImageConversionOutcome::Converted;
}

Gfx::ShareableBitmap CanvasHost::read_back_surface(Gfx::PaintingSurface& surface, Gfx::IntRect rect, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space)
{
    auto clipped_rect = rect.intersected(surface.rect());
    if (clipped_rect.is_empty())
        return {};

    // Unpremultiplied pixels are for ImageData, which stores them as RGBA8888. Reading into that format lets the
    // surface do the conversion.
    auto format = alpha_type == Gfx::AlphaType::Unpremultiplied ? Gfx::BitmapFormat::RGBA8888 : Gfx::BitmapFormat::BGRA8888;
    auto bitmap_or_error = Gfx::Bitmap::create_shareable(format, alpha_type, clipped_rect.size());
    if (bitmap_or_error.is_error())
        return {};

    auto bitmap = bitmap_or_error.release_value();
    surface.flush();
    surface.read_into_bitmap(*bitmap, clipped_rect.location(), color_space);
    return Gfx::ShareableBitmap { move(bitmap), Gfx::ShareableBitmap::ConstructWithKnownGoodBitmap };
}

Optional<Gfx::IntSize> CanvasHost::read_back_surface_into(Gfx::PaintingSurface& surface, Gfx::IntRect rect, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space, Bytes pixels)
{
    auto clipped_rect = rect.intersected(surface.rect());
    if (clipped_rect.is_empty())
        return {};
    auto pitch = static_cast<size_t>(clipped_rect.width()) * sizeof(u32);
    if (pitch * static_cast<size_t>(clipped_rect.height()) > pixels.size())
        return {};

    auto format = alpha_type == Gfx::AlphaType::Unpremultiplied ? Gfx::BitmapFormat::RGBA8888 : Gfx::BitmapFormat::BGRA8888;
    auto bitmap = Gfx::Bitmap::create_wrapper(format, alpha_type, clipped_rect.size(), pitch, pixels.data());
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

RefPtr<Gfx::PaintingSurface> CanvasHost::presented_surface(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    if (!context)
        return nullptr;

    return context->visit(
        [](Canvas2DContext& canvas_context) -> RefPtr<Gfx::PaintingSurface> {
            return canvas_context.presented_surface;
        },
        [](WebGLContext& gl_context) -> RefPtr<Gfx::PaintingSurface> {
            return gl_context->presented_surface();
        });
}

RefPtr<Gfx::PaintingSurface> CanvasHost::canvas_2d_surface(Compositing::CanvasId canvas_id) const
{
    auto it = m_contexts.find(canvas_id);
    if (it == m_contexts.end())
        return nullptr;
    auto const* canvas_context = it->value.get_pointer<Canvas2DContext>();
    if (!canvas_context)
        return nullptr;
    return canvas_context->draw_surface;
}

Optional<Gfx::IntSize> CanvasHost::read_back_canvas_2d_pixels(Compositing::CanvasId canvas_id, Gfx::IntRect rect, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space, Bytes pixels)
{
    auto* context = this->context(canvas_id);
    if (!context)
        return {};
    auto* canvas_context = context->get_pointer<Canvas2DContext>();
    if (!canvas_context)
        return {};
    return read_back_surface_into(canvas_context->draw_surface, rect, alpha_type, color_space, pixels);
}

}
