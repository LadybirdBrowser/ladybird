/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/BitmapExport.h>
#include <Compositor/Canvas2DCommandPlayer.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/VideoFrameHolds.h>
#include <Compositor/VideoFrameSkia.h>
#include <LibCompositing/CanvasSize.h>
#include <LibCompositing/DisplayList/DisplayListCommand.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Font/Font.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <core/SkImage.h>
#include <harfbuzz/hb.h>

namespace Compositor {

struct CanvasHost::VideoFrameImage {
    AK_ALLOC_WITH_KMALLOC;

    u64 generation { 0 };
    // Kept until replaced, since the GPU samples the image after the commands are played.
    RefPtr<Media::VideoFrame> frame;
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

NonnullOwnPtr<Canvas2DCommandPlayer> CanvasHost::create_2d_command_player(NonnullRefPtr<Gfx::PaintingSurface> surface, bool alpha, Gfx::ColorSpace const& color_space, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context)
{
    auto player = make<Canvas2DCommandPlayer>(move(surface), color_space, Canvas2DCommandPlayer::Resolvers {
                                                                              .canvas_surface = [this](u64 id) { return canvas_2d_source(Compositing::CanvasId { id }); },
                                                                              .font = [this](u64 id) { return canvas_2d_font(Compositing::FontResourceId { id }); },
                                                                              .image_frame = [this](u64 id) { return canvas_2d_image_frame(id); },
                                                                              .video_frame_image = [this, skia_backend_context](u64 handle, u64 generation, Gfx::IntSize& picture_size) { return held_video_frame_image(Media::VideoSinkHandle { handle }, generation, skia_backend_context, picture_size); },
                                                                          });

    // https://html.spec.whatwg.org/multipage/canvas.html#the-canvas-settings:concept-canvas-alpha
    // "Thus, the bitmap of such a context starts off as opaque black instead of transparent black"
    // AD-HOC: Skia hands out a fully transparent surface by default; only clear when alpha is disabled.
    if (!alpha)
        player->clear(Gfx::Color::Black);

    return player;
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

    auto skia_backend_context = will_read_frequently ? nullptr : m_skia_backend_context;
    auto format = alpha ? Gfx::BitmapFormat::BGRA8888 : Gfx::BitmapFormat::BGRx8888;
    auto surface_or_error = Gfx::PaintingSurface::try_create_with_size(size, format, Gfx::AlphaType::Premultiplied, skia_backend_context, color_space, Gfx::PaintingSurface::TextAntialiasing::Grayscale, Gfx::PixelRange::Standard, Gfx::PaintingSurface::HostView::Deferred);
    if (surface_or_error.is_error()) {
        dbgln("Unable to create a {}x{} 2D canvas context: {}", size.width(), size.height(), surface_or_error.error());
        return false;
    }
    auto surface = surface_or_error.release_value();
    bool const native = RustFFI::compositor_native_pixel_operations_enabled();
    if (native && !alpha && !RustFFI::compositor_initialize_opaque_canvas(surface.ptr()))
        return false;
    auto drawing = native ? Canvas2DDrawing { surface } : Canvas2DDrawing { create_2d_command_player(surface, alpha, color_space, skia_backend_context) };

    // NB: A canvas that draws in memory still presents onto the GPU, if there is one. A present then uploads it once,
    //     instead of every composited frame uploading a fresh snapshot of it.
    PresentableSurfacePool presented_surfaces;
    auto presented_surface_or_error = present_into_surface_of_pool(presented_surfaces, *surface, m_skia_backend_context);
    if (presented_surface_or_error.is_error()) {
        dbgln("Unable to create the presented surface of a {}x{} 2D canvas context: {}", size.width(), size.height(), presented_surface_or_error.error());
        return false;
    }
    auto presented_surface = presented_surface_or_error.release_value();
    m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, *presented_surface);
    Canvas2DContext context {
        .drawing = move(drawing),
        .presented_surfaces = move(presented_surfaces),
        .presented_surface = presented_surface->painting_surface(),
    };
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

Gfx::PaintingSurface& CanvasHost::Canvas2DContext::surface() const
{
    return drawing.visit(
        [](NonnullRefPtr<Gfx::PaintingSurface> const& surface) -> Gfx::PaintingSurface& { return *surface; },
        [](NonnullOwnPtr<Canvas2DCommandPlayer> const& player) -> Gfx::PaintingSurface& { return *player->surface(); });
}

CanvasHost::Canvas2DContext& CanvasHost::canvas_2d_context(Compositing::CanvasId canvas_id)
{
    auto* context = this->context(canvas_id);
    VERIFY(context);
    return context->get<Canvas2DContext>();
}

bool CanvasHost::Canvas2DContext::is_double_buffered() const
{
    return presented_surface.ptr() != &surface();
}

bool CanvasHost::present_copy_of_2d_context(Compositing::CanvasId canvas_id, Canvas2DContext& context, bool content_is_new)
{
    auto presented_surface_or_error = present_into_surface_of_pool(context.presented_surfaces, context.surface(), m_skia_backend_context);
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
    m_canvas_surface_registry.set_canvas_surface(m_canvas_surface_owner_id, canvas_id, context.surface());
    return true;
}

bool CanvasHost::try_stop_double_buffering_2d_context(Compositing::CanvasId canvas_id)
{
    auto& context = canvas_2d_context(canvas_id);
    NonnullRefPtr<Gfx::PaintingSurface> draw_surface = context.surface();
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

Gfx::Font const* CanvasHost::canvas_2d_font(Compositing::FontResourceId font_id) const
{
    if (!m_described_canvas_2d_fonts.contains(font_id))
        return nullptr;
    return &m_described_canvas_2d_fonts.font(font_id);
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

CanvasHost::Canvas2DPainting CanvasHost::begin_2d_painting(Compositing::CanvasId canvas_id, Compositing::RegisteredImageFrames const& registered_image_frames)
{
    VERIFY(!m_image_frames_registered_while_painting);
    m_image_frames_registered_while_painting = &registered_image_frames;
    m_painting_sampled_video_frame_on_gpu = false;
    auto const& context = canvas_2d_context(canvas_id);
    auto const* player = context.drawing.get_pointer<NonnullOwnPtr<Canvas2DCommandPlayer>>();
    return { context.surface(), player ? player->ptr() : nullptr };
}

Gfx::PaintingSurface const* CanvasHost::canvas_2d_source(Compositing::CanvasId canvas_id)
{
    auto const* context = this->context(canvas_id);
    if (!context)
        return nullptr;
    if (auto const* canvas = context->get_pointer<Canvas2DContext>())
        return &canvas->surface();
    return m_canvas_surface_registry.canvas_surface(m_canvas_surface_owner_id, canvas_id);
}

Gfx::DecodedImageFrame const* CanvasHost::canvas_2d_image_frame(u64 frame_id) const
{
    if (!m_image_frames_registered_while_painting)
        return nullptr;
    auto frame = m_image_frames_registered_while_painting->image_frame(Compositing::ImageFrameResourceId { frame_id });
    return frame ? &frame->frame() : nullptr;
}

Optional<Gfx::FloatRect> CanvasHost::canvas_2d_command_bounds(Compositing::DisplayListCommandType command_type, ReadonlyBytes payload) const
{
    using namespace Compositing;

    if (command_type == DisplayListCommandType::Canvas2DPutImageFrame) {
        auto command = read_display_list_object<Canvas2DPutImageFrame>(payload);
        auto const* frame = canvas_2d_image_frame(command.frame_id.value());
        if (!frame)
            return Gfx::FloatRect {};
        return Gfx::IntRect { command.position, frame->size() }.to_type<float>();
    }
    if (command_type != DisplayListCommandType::Canvas2DDrawGlyphRuns)
        return {};
    auto command = read_display_list_object<Canvas2DDrawGlyphRuns>(payload);
    auto tape_glyphs = payload.slice(command.glyphs.offset, command.glyphs.size);
    auto tape_runs = payload.slice(command.runs.offset, command.runs.size);
    // The glyph extents are in units of 1/64 of a pixel with y up. They grow to include synthesis, antialiasing and rounding.
    Gfx::FloatRect bounds;
    for (size_t offset = 0; offset < tape_runs.size(); offset += sizeof(Canvas2DGlyphRun)) {
        auto run = read_display_list_object<Canvas2DGlyphRun>(tape_runs.slice(offset));
        auto run_glyphs = tape_glyphs.trim(run.glyph_count * sizeof(DisplayListGlyph));
        tape_glyphs = tape_glyphs.slice(run_glyphs.size());
        auto const* font = canvas_2d_font(run.font_id);
        if (!font || run_glyphs.is_empty() || font->is_invisible())
            continue;
        auto skew = AK::abs(AK::tan(AK::to_radians(font->synthesis().oblique_angle)) * (1 - command.horizontal_scale));
        auto outset = font->synthesis().bold ? font->pixel_size() / 16 : 0.0f;
        auto font_ascent = font->pixel_metrics().ascent;
        for (size_t glyph_offset = 0; glyph_offset < run_glyphs.size(); glyph_offset += sizeof(DisplayListGlyph)) {
            auto glyph = read_display_list_object<DisplayListGlyph>(run_glyphs.slice(glyph_offset));
            hb_glyph_extents_t extents {};
            if (!hb_font_get_glyph_extents(font->harfbuzz_font(), glyph.glyph_id, &extents) || extents.width == 0 || extents.height == 0)
                continue;
            auto x0 = static_cast<float>(extents.x_bearing) * command.horizontal_scale / Gfx::text_shaping_resolution;
            auto x1 = static_cast<float>(extents.x_bearing + extents.width) * command.horizontal_scale / Gfx::text_shaping_resolution;
            auto top = -static_cast<float>(extents.y_bearing) / Gfx::text_shaping_resolution - outset;
            auto bottom = -static_cast<float>(extents.y_bearing + extents.height) / Gfx::text_shaping_resolution + outset;
            auto reach_x = skew * max(AK::abs(top), AK::abs(bottom)) + outset;
            auto left = AK::floor(min(x0, x1) - reach_x) - 1;
            auto right = AK::ceil(max(x0, x1) + reach_x) + 1;
            auto x = glyph.position.x() * command.horizontal_scale;
            auto y = glyph.position.y() + font_ascent;
            bounds.unite(Gfx::FloatRect::from_two_points({ x + left, y + AK::floor(top) - 1 }, { x + right, y + AK::ceil(bottom) + 1 }));
        }
    }
    if (!__builtin_isfinite(bounds.left()) || !__builtin_isfinite(bounds.top()) || !__builtin_isfinite(bounds.right()) || !__builtin_isfinite(bounds.bottom()))
        return {};
    return bounds.translated(command.translation);
}

bool CanvasHost::end_2d_painting_reporting_whether_video_frames_were_sampled_on_gpu()
{
    m_image_frames_registered_while_painting = nullptr;
    return m_painting_sampled_video_frame_on_gpu;
}

void CanvasHost::flush_2d_contexts(ReadonlySpan<Compositing::CanvasId> canvas_ids)
{
    if (!m_skia_backend_context)
        return;
    for (auto canvas_id : canvas_ids)
        m_skia_backend_context->flush_and_submit(canvas_2d_context(canvas_id).surface());
}

sk_sp<SkImage> CanvasHost::held_video_frame_image(Media::VideoSinkHandle handle, u64 generation, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context_of_canvas, Gfx::IntSize& picture_size)
{
    auto* video_frame_image = m_video_frame_images.get(handle).value_or(nullptr);
    if (!video_frame_image || video_frame_image->generation != generation) {
        auto frame = m_video_frame_holds.held_frame(handle, generation);
        if (!frame)
            return nullptr;
        auto new_video_frame_image = make<VideoFrameImage>(generation, move(frame), sk_sp<SkImage> {}, sk_sp<SkImage> {});
        video_frame_image = new_video_frame_image.ptr();
        m_video_frame_images.set(handle, move(new_video_frame_image));
    }
    picture_size = video_frame_image->frame->size().to_type<int>();

    if (!skia_backend_context_of_canvas) {
        if (!video_frame_image->image_in_memory)
            video_frame_image->image_in_memory = sk_image_in_memory_from_video_frame(*video_frame_image->frame, m_skia_backend_context);
        return video_frame_image->image_in_memory;
    }

    if (!video_frame_image->image_on_gpu) {
        video_frame_image->image_on_gpu = sk_image_from_video_frame(*video_frame_image->frame, skia_backend_context_of_canvas);
        if (video_frame_image->image_on_gpu)
            m_painting_sampled_video_frame_on_gpu = true;
    }
    return video_frame_image->image_on_gpu;
}

void CanvasHost::forget_video_sink(Media::VideoSinkHandle handle)
{
    m_video_frame_images.remove(handle);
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

RefPtr<Media::VideoFrame> CanvasHost::held_video_frame(Media::VideoSinkHandle handle, u64 generation) const
{
    return m_video_frame_holds.held_frame(handle, generation);
}

RustFFI::FfiImageConversionOutcome CanvasHost::convert_image_for_webgl_upload(u64 client, RustFFI::FfiImageSource source, Compositing::RegisteredImageFrames const& registered_image_frames, Gfx::ExportFormat format, int export_flags, Optional<Gfx::IntSize> target_size, Gfx::BitmapExportResult& out_pixels) const
{
    Optional<BitmapInColorSpace> bitmap;
    if (source.is_canvas_2d) {
        auto surface = canvas_2d_surface(Compositing::CanvasId { source.id });
        if (!surface)
            return RustFFI::FfiImageConversionOutcome::Failed;
        auto canvas_bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, surface->size());
        if (canvas_bitmap.is_error())
            return RustFFI::FfiImageConversionOutcome::Failed;
        surface->read_pixels(*canvas_bitmap.value());
        bitmap = BitmapInColorSpace { canvas_bitmap.release_value(), {} };
    } else if (!source.is_held_video_frame) {
        auto image_frame = registered_image_frames.image_frame(Compositing::ImageFrameResourceId { source.id });
        if (!image_frame)
            return RustFFI::FfiImageConversionOutcome::UnknownImageFrame;
        bitmap = BitmapInColorSpace { image_frame->frame().bitmap_sharing_pixels(), image_frame->frame().color_space() };
    } else if (auto video_frame = held_video_frame(Media::VideoSinkHandle { source.id }, source.generation)) {
        auto native_bitmap = [&]() -> ErrorOr<BitmapInColorSpace> {
            auto const& cicp = video_frame->cicp();
            auto const transfer = cicp.transfer_characteristics();
            if (!video_frame->surface() && transfer != Media::TransferCharacteristics::SMPTE2084 && transfer != Media::TransferCharacteristics::HLG) {
                if (auto pixels = video_frame->to_bitmap(); !pixels.is_error()) {
                    auto color = Gfx::ColorSpace::from_cicp(cicp);
                    return BitmapInColorSpace { pixels.release_value(), color.is_error() ? Gfx::ColorSpace {} : color.release_value() };
                }
            }
            auto size = video_frame->size().to_type<int>();
            auto pixels = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size));
            if (!RustFFI::compositor_read_held_video_bitmap(client, source.id, source.generation, size,
                    { reinterpret_cast<u8*>(pixels->begin()), pixels->size_in_bytes() }, pixels->pitch()))
                return Error::from_string_literal("Video frame pixels are unavailable");
            return BitmapInColorSpace { move(pixels), {} };
        };
        auto video_bitmap = RustFFI::compositor_native_pixel_operations_enabled()
            ? native_bitmap()
            : bitmap_from_video_frame(*video_frame, m_skia_backend_context);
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
    if (!surface.read_pixels(*bitmap, clipped_rect.location(), color_space))
        return {};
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
    if (!surface.read_pixels(*bitmap.value(), clipped_rect.location(), color_space))
        return {};
    return clipped_rect.size();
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
    return &canvas_context->surface();
}

Optional<Gfx::IntSize> CanvasHost::read_back_canvas_2d_pixels(Compositing::CanvasId canvas_id, Gfx::IntRect rect, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space, Bytes pixels)
{
    auto* context = this->context(canvas_id);
    if (!context)
        return {};
    auto* canvas_context = context->get_pointer<Canvas2DContext>();
    if (!canvas_context)
        return {};
    return read_back_surface_into(canvas_context->surface(), rect, alpha_type, color_space, pixels);
}

}
