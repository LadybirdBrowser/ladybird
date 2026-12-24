/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringHash.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <core/SkBitmap.h>
#include <core/SkBlurTypes.h>
#include <core/SkCanvas.h>
#include <core/SkColorFilter.h>
#include <core/SkColorSpace.h>
#include <core/SkImageFilter.h>
#include <core/SkMaskFilter.h>
#include <core/SkPath.h>
#include <core/SkPathBuilder.h>
#include <core/SkPathEffect.h>
#include <core/SkPicture.h>
#include <core/SkPictureRecorder.h>
#include <core/SkRRect.h>
#include <core/SkSurface.h>
#include <core/SkSurfaceProps.h>
#include <core/SkTextBlob.h>
#include <effects/SkDashPathEffect.h>
#include <effects/SkGradient.h>
#include <effects/SkImageFilters.h>
#include <effects/SkLumaColorFilter.h>
#include <effects/SkRuntimeEffect.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/SkImageGanesh.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>

#include <Compositor/DisplayListRasterCache.h>
#include <Compositor/FontSkia.h>
#include <Compositor/GainMapSkia.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaPainter.h>
#include <Compositor/SkiaUtils.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/RustFFI.h>
#include <private/SkGainmapShader.h>

namespace Compositor {

using namespace Compositing;

static SkM44 to_skia_matrix4x4(Gfx::FloatMatrix4x4 const& matrix)
{
    return SkM44(
        matrix[0, 0],
        matrix[0, 1],
        matrix[0, 2],
        matrix[0, 3],
        matrix[1, 0],
        matrix[1, 1],
        matrix[1, 2],
        matrix[1, 3],
        matrix[2, 0],
        matrix[2, 1],
        matrix[2, 2],
        matrix[2, 3],
        matrix[3, 0],
        matrix[3, 1],
        matrix[3, 2],
        matrix[3, 3]);
}

DisplayListPainterResources::DisplayListPainterResources(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, DrawnResources const& drawn_resources, DisplayListRasterCache& raster_cache)
    : m_skia_backend_context(move(skia_backend_context))
    , m_drawn_resources(drawn_resources)
    , m_raster_cache(raster_cache)
{
}

Gfx::FFI::FontFacts const* DisplayListPainterResources::font(FontResourceId id) const
{
    return m_drawn_resources.font(id);
}

Optional<DrawnImageFrame> DisplayListPainterResources::image_frame(ImageFrameResourceId id) const
{
    return m_drawn_resources.image_frame(id);
}

sk_sp<SkImage> DisplayListPainterResources::image_of_image_frame(Gfx::DecodedImageFrame const& frame, ImageFrameResourceId id) const
{
    return m_raster_cache.image_for_image_frame(frame, id, m_skia_backend_context);
}

sk_sp<SkImage> DisplayListPainterResources::image_of_canvas(Gfx::PaintingSurface const& surface) const
{
    if (m_skia_backend_context || !surface.skia_backend_context())
        return surface.sk_image_snapshot<sk_sp<SkImage>>();
    auto bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, surface.size());
    if (bitmap.is_error())
        return nullptr;
    surface.read_into_bitmap(*bitmap.value());
    return Gfx::sk_image_adopting_bitmap(bitmap.release_value(), {});
}

sk_sp<SkImage> DisplayListPainterResources::image_of_video_frame(Media::VideoSinkHandle handle, LadybirdMediaRustVideoFrame const* frame, Gfx::IntSize& visible_size) const
{
    return m_raster_cache.image_for_video_sink(handle, RetainedVideoFrame::retain(frame), m_skia_backend_context, visible_size);
}

SkiaPainter::SkiaPainter(Gfx::PaintingSurface& surface, RustFFI::CanvasAtStart const& canvas_at_start, PainterResources const& resources, PainterOptions options)
    : m_resources(resources)
    , m_options(options)
    , m_surface(surface)
    , m_color_space_of_colors(options.colors_are_in_surface_color_space ? surface.sk_surface().imageInfo().colorSpace() : nullptr)
    , m_canvas_at_start(canvas_at_start)
{
    auto& canvas = surface.canvas();
    m_save_count_of_canvas_before_painting = canvas.save();
    start_canvas(canvas, canvas_at_start);
}

SkiaPainter::~SkiaPainter()
{
    surface().canvas().restoreToCount(m_save_count_of_canvas_before_painting);
}

SkCanvas& SkiaPainter::canvas_for_drawing()
{
    if (auto const& context = m_resources.skia_backend_context())
        context->submit_if_resource_cache_is_over_budget();
    return surface().canvas();
}

void SkiaPainter::start_canvas(SkCanvas& canvas, RustFFI::CanvasAtStart const& canvas_at_start)
{
    canvas.resetMatrix();
    auto const& clip = canvas_at_start.clip_bounds;
    auto clip_in_pixels = SkIRect::MakeXYWH(clip.x(), clip.y(), clip.width(), clip.height());
    if (clip_in_pixels != canvas.getDeviceClipBounds())
        canvas.clipIRect(clip_in_pixels);
    canvas.setMatrix(to_skia_matrix4x4(canvas_at_start.matrix));
}

struct SkiaPainter::FoundImage {
    RustFFI::FfiImageSource const& source;
    sk_sp<SkImage> image {};
    Optional<DrawnImageFrame> image_frame {};
    Gfx::IntSize visible_size_of_video {};
};

// The C++ ends of the raster painter the Rust replay drives.
struct SkiaPainter::PainterCallbacks {
    static SkiaPainter& painter(void* context) { return *static_cast<SkiaPainter*>(context); }

    static RustFFI::FfiRasterPainter for_painter(SkiaPainter& painter)
    {
        return {
            .context = &painter,
            .start = painter.m_canvas_at_start,
            .paints_on_gpu = painter.m_resources.skia_backend_context() != nullptr,
            .set_matrix = [](void* context, Gfx::FloatMatrix4x4 const* matrix) { PainterCallbacks::painter(context).set_matrix(*matrix); },
            .push_clip = [](void* context, ReplayClip const* clip) { PainterCallbacks::painter(context).push_clip(*clip); },
            .push_clip_path = [](void* context, Gfx::FFI::PathGeometryData const* path, u64 path_identity, Gfx::WindingRule winding_rule) { PainterCallbacks::painter(context).push_clip_path(Gfx::PathData::from_ffi(*path), path_identity, winding_rule); },
            .push_layer = [](void* context, ReplayLayer const* layer) { PainterCallbacks::painter(context).push_layer(*layer); },
            .pop = [](void* context) { PainterCallbacks::painter(context).pop(); },
            .push_device_space_plane_clip = [](void* context, Gfx::FloatVector3 const* vertices, size_t vertex_count) { PainterCallbacks::painter(context).push_device_space_plane_clip({ vertices, vertex_count }); },
            .push_transform = [](void* context, Gfx::AffineTransform const* transform) { PainterCallbacks::painter(context).push_transform(*transform); },
            .push = [](void* context) { PainterCallbacks::painter(context).surface().canvas().save(); },
            .clip_path_bytes = [](void* context, u8 const* path_bytes, size_t path_bytes_size, Gfx::WindingRule winding_rule, Compositing::ClipMode mode) { PainterCallbacks::painter(context).clip_path_bytes({ path_bytes, path_bytes_size }, winding_rule, mode); },
            .draw_glyph_run = [](void* context, RustFFI::GlyphRunDraw const* draw, RustFFI::FfiPaint const* paint) { PainterCallbacks::painter(context).draw_glyph_run(*draw, *paint); },
            .bounds_of_glyph_run = [](void* context, RustFFI::GlyphRunDraw const* draw, Gfx::FloatRect* bounds) { PainterCallbacks::painter(context).bounds_of_glyph_run(*draw, *bounds); },
            .with_image = [](void* context, RustFFI::FfiImageSource const* source, void (*use_image)(void*, void const*), void* use_context) { PainterCallbacks::painter(context).with_image(*source, { use_image, use_context }); },
            .draw_image = [](void* context, void const* image, RustFFI::ImageDraw const* draw) { PainterCallbacks::painter(context).draw_image(*static_cast<FoundImage const*>(image), *draw); },
            .make_raster = [](void* context, Gfx::IntSize size, RustFFI::CanvasAtStart const* canvas_at_start, void (*paint)(void*, RustFFI::FfiRasterPainter*), void* paint_context) -> void* { return PainterCallbacks::painter(context).make_raster(size, *canvas_at_start, { paint, paint_context }).release(); },
            .draw_raster = [](void* context, void* raster, RustFFI::RasterDraw const* draw) { PainterCallbacks::painter(context).draw_raster(*static_cast<SkImage*>(raster), *draw); },
            .paint_image_frame = [](void* context, Gfx::IntSize size, RustFFI::CanvasAtStart const* canvas_at_start, void (*paint)(void*, RustFFI::FfiRasterPainter*), void* paint_context) -> void* { return PainterCallbacks::painter(context).paint_image_frame(size, *canvas_at_start, { paint, paint_context }).leak_ptr(); },
            .fill = [](void* context, RustFFI::FfiShape const* shape, RustFFI::FfiPaint const* paint) { PainterCallbacks::painter(context).fill(*shape, *paint); },
            .stroke = [](void* context, RustFFI::FfiShape const* shape, RustFFI::Stroke const* stroke, RustFFI::FfiPaint const* paint) { PainterCallbacks::painter(context).stroke(*shape, *stroke, *paint); },
            .release_raster = [](void* raster) { static_cast<SkImage*>(raster)->unref(); },
            .draw_surface = [](void* context, RustFFI::SurfaceDraw const* draw) { PainterCallbacks::painter(context).draw_surface(*draw); },
        };
    }
};

RustFFI::FfiRasterPainter SkiaPainter::raster_painter()
{
    return PainterCallbacks::for_painter(*this);
}

static SkRRect to_skia_rrect(auto const& rect, Gfx::CornerRadii const& corner_radii)
{
    SkRRect rrect;
    SkVector radii[4];
    radii[0].set(corner_radii.top_left.horizontal_radius, corner_radii.top_left.vertical_radius);
    radii[1].set(corner_radii.top_right.horizontal_radius, corner_radii.top_right.vertical_radius);
    radii[2].set(corner_radii.bottom_right.horizontal_radius, corner_radii.bottom_right.vertical_radius);
    radii[3].set(corner_radii.bottom_left.horizontal_radius, corner_radii.bottom_left.vertical_radius);
    rrect.setRectRadii(to_skia_rect(rect), radii);
    return rrect;
}

// NB: MakeRectXY() rounds the corners of scrollbar thumbs differently than setRectRadii().
static SkRRect to_skia_rrect(RustFFI::RoundedRect const& rounded_rect)
{
    auto const& radii = rounded_rect.corner_radii;
    if (radii[0].width() == radii[0].height() && radii[1] == radii[0] && radii[2] == radii[0] && radii[3] == radii[0])
        return SkRRect::MakeRectXY(to_skia_rect(rounded_rect.rect), radii[0].width(), radii[0].height());
    SkVector skia_radii[4];
    for (size_t i = 0; i < 4; ++i)
        skia_radii[i].set(radii[i].width(), radii[i].height());
    SkRRect rrect;
    rrect.setRectRadii(to_skia_rect(rounded_rect.rect), skia_radii);
    return rrect;
}

static void clip_to_rounded_rect(SkCanvas& canvas, auto const& rect, Gfx::CornerRadii const& corner_radii, SkClipOp clip_op, bool anti_aliased = true)
{
    if (corner_radii.has_any_radius())
        canvas.clipRRect(to_skia_rrect(rect, corner_radii), clip_op, anti_aliased);
    else
        canvas.clipRect(to_skia_rect(rect), clip_op, anti_aliased);
}

static void apply_compositing_and_blending_operator(SkPaint& paint, Gfx::CompositingAndBlendingOperator compositing_and_blending_operator)
{
    if (compositing_and_blending_operator != Gfx::CompositingAndBlendingOperator::Normal)
        paint.setBlender(Gfx::to_skia_blender(compositing_and_blending_operator));
}

static bool blends_with_backdrop_of_its_own(Blend const& blend)
{
    return blend.isolated_backdrop_color.alpha() != 0;
}

static void set_blended_shader(SkPaint& paint, sk_sp<SkShader> shader, Blend const& blend)
{
    if (blends_with_backdrop_of_its_own(blend)) {
        auto backdrop_shader = SkShaders::Color(to_skia_color(blend.isolated_backdrop_color));
        shader = SkShaders::Blend(Gfx::to_skia_blender(blend.compositing_and_blending_operator), move(backdrop_shader), move(shader));
    } else {
        apply_compositing_and_blending_operator(paint, blend.compositing_and_blending_operator);
    }
    paint.setShader(move(shader));
}

// Default sampling lands a tile's pixels unchanged where both rects have one size, as when the compositor copies them
// outside the replay.
void SkiaPainter::draw_surface(RustFFI::SurfaceDraw const& draw)
{
    auto const& source = *static_cast<Gfx::PaintingSurface const*>(draw.surface);
    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrcOver);
    source.draw_into(canvas_for_drawing(), draw.source_rect, draw.target_rect, draw.filtered, paint);
}

// Images invert lightness in Oklab, same as solid colors. Skia's high-contrast filter inverts through HSL, which sends
// white to black where a fill of that same white lands on the dark surface color. A page with both would show the seam.
sk_sp<SkColorFilter> force_dark_image_color_filter(bool as_fill)
{
    static NeverDestroyed<Array<sk_sp<SkColorFilter>, 2>> filters = [] {
        auto result = SkRuntimeEffect::MakeForColorFilter(SkString(R"(
            uniform int as_fill;
            const float LIGHTNESS_LIFT = 1.2264;
            const float GRAY_BRIGHTNESS_THRESHOLD = 32.0 / 255.0;
            const float GRAY_BAND_FLOOR = 18.0 / 255.0;
            const float3 DARK_SURFACE = float3(28.0, 28.0, 30.0) / 255.0;

            float3 to_linear(float3 c) {
                return mix(c / 12.92, pow((c + 0.055) / 1.055, float3(2.4)), step(float3(0.04045), c));
            }

            float3 to_srgb(float3 c) {
                return mix(c * 12.92, 1.055 * pow(c, float3(1.0 / 2.4)) - 0.055, step(float3(0.0031308), c));
            }

            half4 main(half4 color) {
                // A runtime color filter is handed premultiplied color and must return it that way, but the
                // transfer functions below only make sense on the color as authored.
                if (color.a <= 0.0)
                    return color;
                float3 rgb = float3(color.rgb) / float(color.a);

                float3 lin = to_linear(rgb);
                float3 lms = pow(float3(
                    0.41222146 * lin.r + 0.53633255 * lin.g + 0.051445995 * lin.b,
                    0.2119035  * lin.r + 0.6806995  * lin.g + 0.10739696  * lin.b,
                    0.08830246 * lin.r + 0.28171885 * lin.g + 0.6299787   * lin.b), float3(1.0 / 3.0));

                float l = 0.21045426  * lms.x + 0.7936178   * lms.y - 0.004072047 * lms.z;
                if (as_fill != 0 && l <= LIGHTNESS_LIFT / 2.0)
                    return color;
                float a = 1.9779985   * lms.x - 2.4285922   * lms.y + 0.4505937   * lms.z;
                float b = 0.025904037 * lms.x + 0.78277177  * lms.y - 0.80867577  * lms.z;

                l = min(LIGHTNESS_LIFT - l, 1.0);

                float3 back = float3(
                    l + 0.39633778  * a + 0.21580376 * b,
                    l - 0.105561346 * a - 0.06385417 * b,
                    l - 0.08948418  * a - 1.2914855  * b);
                back = back * back * back;

                // The lift pushes saturated colors out of sRGB, so this matrix can return negative linear components,
                // and those can't reach the transfer function: mix() evaluates both of its arms, so pow() would see the
                // negative base and yield NaN even though step() then picks the linear arm. This clamp is the
                // per-channel gamut clip; the outer one only guards the transfer function's rounding at 1.0.
                float3 inverted = clamp(to_srgb(clamp(float3(
                     4.0767417    * back.x - 3.3077116 * back.y + 0.23096994 * back.z,
                    -1.268438     * back.x + 2.6097574 * back.y - 0.34131938 * back.z,
                    -0.0041960863 * back.x - 0.7034186 * back.y + 1.7076147  * back.z), 0.0, 1.0)), 0.0, 1.0);

                // Grays landing in the band snap to one dark surface color, rather than a spread of near-blacks.
                float epsilon = 1.0 / 255.0;
                if (abs(inverted.r - inverted.g) <= epsilon && abs(inverted.r - inverted.b) <= epsilon
                    && inverted.r < GRAY_BRIGHTNESS_THRESHOLD && inverted.r > GRAY_BAND_FLOOR) {
                    inverted = DARK_SURFACE;
                }

                return half4(half3(inverted) * color.a, color.a);
            }
        )"));
        VERIFY(result.effect);
        SkRuntimeColorFilterBuilder builder(result.effect);
        builder.uniform("as_fill") = 0;
        auto image = builder.makeColorFilter();
        builder.uniform("as_fill") = 1;
        return Array<sk_sp<SkColorFilter>, 2> { move(image), builder.makeColorFilter() };
    }();

    return filters.get()[as_fill];
}

void SkiaPainter::with_image(RustFFI::FfiImageSource const& source, ImageUse image_use)
{
    FoundImage found_image { source };
    auto& image = found_image.image;
    switch (source.kind) {
    case RustFFI::ImageSourceKind::ImageFrame:
        found_image.image_frame = m_resources.image_frame(source.image_frame.id);
        if (found_image.image_frame.has_value())
            image = m_resources.image_of_image_frame(*found_image.image_frame->frame, source.image_frame.id);
        break;
    case RustFFI::ImageSourceKind::Canvas:
        image = m_resources.image_of_canvas(*static_cast<Gfx::PaintingSurface const*>(source.surface));
        break;
    case RustFFI::ImageSourceKind::VideoFrame:
        image = m_resources.image_of_video_frame(source.video_sink_handle, static_cast<LadybirdMediaRustVideoFrame const*>(source.video_frame), found_image.visible_size_of_video);
        break;
    case RustFFI::ImageSourceKind::Surface:
        image = static_cast<Gfx::PaintingSurface*>(source.surface)->sk_image_snapshot<sk_sp<SkImage>>();
        break;
    }
    if (image)
        image_use.use_image(image_use.context, &found_image);
}

// Display lists name parts of an image in its own pixels, of which the frame may hold a reduction.
static Gfx::FloatRect in_pixels_of_frame(DrawnImageFrame const& image, Gfx::FloatRect rect)
{
    auto frame_size = image.frame->size();
    auto natural_size = image.natural_size;
    if (frame_size == natural_size)
        return rect;
    return rect.scaled(static_cast<float>(frame_size.width()) / natural_size.width(), static_cast<float>(frame_size.height()) / natural_size.height());
}

// Display lists choose mipmaps by the size of the image in its own pixels. A reduction that holds no more pixels than are
// drawn does without them.
static Gfx::ScalingMode scaling_mode_for_frame(DrawnImageFrame const& image, Gfx::ScalingMode scaling_mode, Gfx::FloatSize source_size_in_frame, Gfx::FloatSize destination_size)
{
    if (scaling_mode != Gfx::ScalingMode::BilinearMipmap || image.frame->size() == image.natural_size)
        return scaling_mode;
    auto is_drawn_smaller = [](float destination, float source) {
        return max(rintf(destination), 1.f) < rintf(source);
    };
    if (is_drawn_smaller(destination_size.width(), source_size_in_frame.width()) && is_drawn_smaller(destination_size.height(), source_size_in_frame.height()))
        return scaling_mode;
    return Gfx::ScalingMode::Bilinear;
}

static SkSamplingOptions image_sampling(SkCanvas const& canvas, Optional<DrawnImageFrame> const& frame, Gfx::ScalingMode mode, Gfx::FloatSize source, Gfx::FloatSize destination, bool whole_image, SkMatrix const& pattern_transform = SkMatrix::I())
{
    if (frame.has_value())
        mode = scaling_mode_for_frame(*frame, mode, source, destination);
    if (whole_image && mode == Gfx::ScalingMode::Bilinear) {
        auto transform = canvas.getLocalToDeviceAs3x3();
        transform.preConcat(pattern_transform);
        if (!transform.isTranslate()) {
            transform.preScale(destination.width() / source.width(), destination.height() / source.height());
            auto scale = transform.getMaxScale();
            if (scale > 0 && scale < 1)
                mode = Gfx::ScalingMode::BilinearMipmap;
        }
    }
    return to_skia_sampling_options(mode);
}

sk_sp<SkShader> SkiaPainter::gain_map_shader_for(Gfx::DecodedImageFrame const& frame, ImageFrameResourceId id, sk_sp<SkImage> const& image, Gfx::FloatRect const& src_rect, SkRect const& dst_rect, SkSamplingOptions const& sampling) const
{
    if (!m_resources.raster_cache() || m_options.gain_map_headroom <= 1.f || surface().pixel_range() != Gfx::PixelRange::Extended)
        return nullptr;
    auto const* gain_map = frame.gain_map();
    if (!gain_map || gain_map->metadata.base_hdr_headroom >= gain_map->metadata.alternate_hdr_headroom
        || m_options.gain_map_headroom <= AK::exp2(gain_map->metadata.base_hdr_headroom))
        return nullptr;
    auto gain_map_image = raster_cache().image_for_image_frame(frame, id, m_resources.skia_backend_context(), DisplayListRasterCache::ImageRendition::GainMap);
    if (!gain_map_image)
        return nullptr;

    auto gain_map_rect = src_rect.scaled(static_cast<float>(gain_map_image->width()) / image->width(), static_cast<float>(gain_map_image->height()) / image->height());
    return SkGainmapShader::Make(image, to_skia_rect(src_rect), sampling, gain_map_image, to_skia_rect(gain_map_rect),
        SkSamplingOptions(SkFilterMode::kLinear), Gfx::to_skia_gain_map_info(gain_map->metadata), dst_rect,
        m_options.gain_map_headroom, surface().sk_surface().imageInfo().refColorSpace());
}

void SkiaPainter::draw_image(FoundImage const& found_image, RustFFI::ImageDraw const& draw)
{
    auto const& [source, image, image_frame, visible_size_of_video] = found_image;
    auto is_video = source.kind == RustFFI::ImageSourceKind::VideoFrame;
    Gfx::IntSize whole_picture_size { image->width(), image->height() };
    if (is_video)
        whole_picture_size = { min(visible_size_of_video.width(), image->width()), min(visible_size_of_video.height(), image->height()) };
    auto src_rect = draw.src_rect.value_or(Gfx::FloatRect { {}, whole_picture_size.to_type<float>() });
    if (image_frame.has_value() && draw.src_rect.has_value())
        src_rect = in_pixels_of_frame(*image_frame, src_rect);
    auto drawn_dst_rect = draw.dst_rect;
    if (is_video && draw.src_rect.has_value()) {
        // https://html.spec.whatwg.org/multipage/canvas.html#drawing-images
        // "When the source rectangle is outside the source image, the source rectangle must be clipped to the source
        // image and the destination rectangle must be clipped in the same proportion."
        // NB: The image of a decoder's surface holds whatever the decoder left around the picture, and the renderer that
        //     sent the rectangle is not trusted to keep within the picture.
        if (!isfinite(src_rect.x()) || !isfinite(src_rect.y()) || !isfinite(src_rect.width()) || !isfinite(src_rect.height()))
            return;
        auto clipped_src_rect = src_rect.intersected(Gfx::FloatRect { {}, whole_picture_size.to_type<float>() });
        if (clipped_src_rect.is_empty())
            return;
        auto horizontal_scale = drawn_dst_rect.width() / src_rect.width();
        auto vertical_scale = drawn_dst_rect.height() / src_rect.height();
        drawn_dst_rect = {
            drawn_dst_rect.x() + ((clipped_src_rect.x() - src_rect.x()) * horizontal_scale),
            drawn_dst_rect.y() + ((clipped_src_rect.y() - src_rect.y()) * vertical_scale),
            clipped_src_rect.width() * horizontal_scale,
            clipped_src_rect.height() * vertical_scale,
        };
        src_rect = clipped_src_rect;
    }
    auto dst_rect = to_skia_rect(drawn_dst_rect);
    auto& canvas = canvas_for_drawing();
    auto whole_frame = image_frame.has_value() && !draw.src_rect.has_value();
    auto sampling = image_sampling(canvas, image_frame, draw.scaling_mode, src_rect.size(), drawn_dst_rect.size(), whole_frame);
    auto should_force_dark = image_frame.has_value() && source.image_frame.apply_force_dark && image_frame->should_force_dark(source.image_frame.force_dark_as_fill);
    auto gain_map_shader = image_frame.has_value() && !should_force_dark
        ? gain_map_shader_for(*image_frame->frame, source.image_frame.id, image, src_rect, dst_rect, sampling)
        : nullptr;

    SkPaint paint;
    paint.setAntiAlias(draw.anti_aliased);
    paint.setAlphaf(draw.opacity);
    if (!draw.filter_bytes.is_empty())
        paint.setImageFilter(image_filter_from_bytes(draw.filter_bytes));
    if (blends_with_backdrop_of_its_own(draw.blend)) {
        auto image_shader = move(gain_map_shader);
        if (!image_shader) {
            SkMatrix matrix;
            matrix.setScale(dst_rect.width() / src_rect.width(), dst_rect.height() / src_rect.height());
            matrix.postTranslate(dst_rect.x() - src_rect.x() * dst_rect.width() / src_rect.width(), dst_rect.y() - src_rect.y() * dst_rect.height() / src_rect.height());
            image_shader = image->makeShader(SkTileMode::kDecal, SkTileMode::kDecal, sampling, matrix);
        }
        // The backdrop arrives already resolved by the recorder, so only the image gets the filter; filtering the
        // blended result would run the backdrop through the image transform on top of its own.
        if (should_force_dark)
            image_shader = image_shader->makeWithColorFilter(force_dark_image_color_filter(source.image_frame.force_dark_as_fill));
        set_blended_shader(paint, move(image_shader), draw.blend);
        canvas.drawRect(dst_rect, paint);
        return;
    }

    if (should_force_dark)
        paint.setColorFilter(force_dark_image_color_filter(source.image_frame.force_dark_as_fill));
    if (m_single_image_filter)
        paint.setColorFilter(m_single_image_filter->makeComposed(paint.refColorFilter()));
    apply_compositing_and_blending_operator(paint, draw.blend.compositing_and_blending_operator);
    if (gain_map_shader) {
        paint.setShader(move(gain_map_shader));
        canvas.drawRect(dst_rect, paint);
    } else {
        // NB: The strict constraint turns mipmaps off, so an image frame drawn whole keeps the fast one.
        auto constraint = whole_frame ? SkCanvas::kFast_SrcRectConstraint : SkCanvas::kStrict_SrcRectConstraint;
        canvas.drawImageRect(image.get(), to_skia_rect(src_rect), dst_rect, sampling, &paint, constraint);
    }
}

sk_sp<SkImage> SkiaPainter::make_raster(Gfx::IntSize size, RustFFI::CanvasAtStart const& canvas_at_start, RasterContent content)
{
    // NB: A raster can be larger than any surface, e.g. a background tile far wider than a bitmap can be.
    auto raster_surface_or_error = Gfx::PaintingSurface::try_create_with_size(size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, m_resources.skia_backend_context());
    if (raster_surface_or_error.is_error())
        return nullptr;
    auto raster_surface = raster_surface_or_error.release_value();
    raster_surface->canvas().clear(SK_ColorTRANSPARENT);
    {
        SkiaPainter painter_of_raster { *raster_surface, canvas_at_start, m_resources, m_options };
        auto raster_painter = painter_of_raster.raster_painter();
        content.paint(content.context, &raster_painter);
    }
    return raster_surface->sk_surface().makeImageSnapshot();
}

void SkiaPainter::draw_raster(SkImage& raster, RustFFI::RasterDraw const& draw)
{
    auto sampling = draw.filtered ? SkSamplingOptions(SkFilterMode::kLinear) : SkSamplingOptions();
    SkPaint paint;
    if (draw.apply_force_dark)
        paint.setColorFilter(force_dark_image_color_filter());
    auto& canvas = canvas_for_drawing();
    canvas.save();
    canvas.setMatrix(SkMatrix::I());
    canvas.drawImageRect(&raster, to_skia_rect(draw.source_rect), to_skia_rect(draw.destination_rect), sampling, &paint, SkCanvas::kStrict_SrcRectConstraint);
    canvas.restore();
}

OwnPtr<Gfx::DecodedImageFrame> SkiaPainter::paint_image_frame(Gfx::IntSize size, RustFFI::CanvasAtStart const& canvas_at_start, RasterContent content)
{
    auto const* drawn_resources = m_resources.drawn_resources();
    if (!drawn_resources)
        return {};
    auto bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, size);
    if (bitmap.is_error())
        return {};
    {
        auto surface = Gfx::PaintingSurface::wrap_bitmap(*bitmap.value());
        DisplayListRasterCache raster_cache;
        DisplayListPainterResources resources_on_cpu { {}, *drawn_resources, raster_cache };
        SkiaPainter painter_of_frame { *surface, canvas_at_start, resources_on_cpu, {} };
        auto raster_painter = painter_of_frame.raster_painter();
        content.paint(content.context, &raster_painter);
    }
    auto frame = Gfx::DecodedImageFrame::create(*bitmap.value());
    if (frame.is_error())
        return {};
    return make<Gfx::DecodedImageFrame>(frame.release_value());
}

static SkGradient::Interpolation to_skia_interpolation(Gfx::GradientInterpolationMethod interpolation_method)
{
    SkGradient::Interpolation interpolation;

    if (interpolation_method.type == Gfx::GradientInterpolationMethod::Type::Rectangular) {
        switch (interpolation_method.rectangular_color_space) {
        case Gfx::RectangularColorSpace::Srgb:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kSRGB;
            break;
        case Gfx::RectangularColorSpace::SrgbLinear:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kSRGBLinear;
            break;
        case Gfx::RectangularColorSpace::Lab:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kLab;
            break;
        case Gfx::RectangularColorSpace::Oklab:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kOKLab;
            break;
        case Gfx::RectangularColorSpace::DisplayP3:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kDisplayP3;
            break;
        case Gfx::RectangularColorSpace::A98Rgb:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kA98RGB;
            break;
        case Gfx::RectangularColorSpace::ProphotoRgb:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kProphotoRGB;
            break;
        case Gfx::RectangularColorSpace::Rec2020:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kRec2020;
            break;
        case Gfx::RectangularColorSpace::DisplayP3Linear:
        case Gfx::RectangularColorSpace::XyzD50:
        case Gfx::RectangularColorSpace::XyzD65:
            dbgln("FIXME: Unsupported gradient color space");
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kOKLab;
            break;
        case Gfx::RectangularColorSpace::Xyz:
            VERIFY_NOT_REACHED();
        }
    } else {
        switch (interpolation_method.polar_color_space) {
        case Gfx::PolarColorSpace::Hsl:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kHSL;
            break;
        case Gfx::PolarColorSpace::Hwb:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kHWB;
            break;
        case Gfx::PolarColorSpace::Lch:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kLCH;
            break;
        case Gfx::PolarColorSpace::Oklch:
            interpolation.fColorSpace = SkGradient::Interpolation::ColorSpace::kOKLCH;
            break;
        }

        switch (interpolation_method.hue_interpolation_method) {
        case Gfx::HueInterpolationMethod::Shorter:
            interpolation.fHueMethod = SkGradient::Interpolation::HueMethod::kShorter;
            break;
        case Gfx::HueInterpolationMethod::Longer:
            interpolation.fHueMethod = SkGradient::Interpolation::HueMethod::kLonger;
            break;
        case Gfx::HueInterpolationMethod::Increasing:
            interpolation.fHueMethod = SkGradient::Interpolation::HueMethod::kIncreasing;
            break;
        case Gfx::HueInterpolationMethod::Decreasing:
            interpolation.fHueMethod = SkGradient::Interpolation::HueMethod::kDecreasing;
            break;
        }
    }

    interpolation.fInPremul = SkGradient::Interpolation::InPremul::kYes;
    return interpolation;
}

static Vector<SkColor4f> to_skia_gradient_colors(RustFFI::Gradient const& gradient)
{
    Vector<SkColor4f> colors;
    colors.ensure_capacity(gradient.colors.size());
    if (!gradient.unclamped_colors.is_empty()) {
        for (auto const& color : gradient.unclamped_colors)
            colors.unchecked_append({ color.red, color.green, color.blue, color.alpha });
        return colors;
    }
    for (auto color : gradient.colors)
        colors.unchecked_append(to_skia_color4f(color));
    return colors;
}

static SkTileMode to_skia_tile_mode(DisplayListGradientSpreadMethod spread_method)
{
    switch (spread_method) {
    case DisplayListGradientSpreadMethod::Pad:
        return SkTileMode::kClamp;
    case DisplayListGradientSpreadMethod::Reflect:
        return SkTileMode::kMirror;
    case DisplayListGradientSpreadMethod::Repeat:
        return SkTileMode::kRepeat;
    default:
        VERIFY_NOT_REACHED();
    }
}

static sk_sp<SkShader> gradient_shader(RustFFI::Gradient const& gradient, sk_sp<SkColorSpace> color_space)
{
    auto colors = to_skia_gradient_colors(gradient);
    auto interpolation = gradient.interpolates_with_method ? to_skia_interpolation(gradient.interpolation_method) : SkGradient::Interpolation {};
    SkGradient skia_gradient { SkGradient::Colors { { colors.data(), colors.size() }, { gradient.positions.data(), gradient.positions.size() }, to_skia_tile_mode(gradient.spread_method), move(color_space) }, interpolation };
    auto matrix = to_skia_matrix(gradient.transform);
    auto start = to_skia_point(gradient.start_point);
    auto end = to_skia_point(gradient.end_point);
    switch (gradient.kind) {
    case RustFFI::GradientKind::Linear: {
        Array const points { start, end };
        return SkShaders::LinearGradient(points.data(), skia_gradient, &matrix);
    }
    case RustFFI::GradientKind::TwoCircleRadial:
        return SkShaders::TwoPointConicalGradient(start, gradient.start_radius, end, gradient.end_radius, skia_gradient, &matrix);
    case RustFFI::GradientKind::Sweep:
        return SkShaders::SweepGradient(start, gradient.start_angle, gradient.end_angle, skia_gradient, &matrix);
    }
    VERIFY_NOT_REACHED();
}

sk_sp<SkShader> SkiaPainter::image_pattern_shader(SkImage& image, RustFFI::FfiPaint const& paint, Optional<DrawnImageFrame> const& image_frame)
{
    auto const& pattern = paint.pattern;
    auto source_rect = pattern.source_rect.value_or(Gfx::FloatRect { 0, 0, static_cast<float>(image.width()), static_cast<float>(image.height()) });
    if (image_frame.has_value() && pattern.source_rect.has_value())
        source_rect = in_pixels_of_frame(*image_frame, source_rect);
    auto tile_rect = pattern.tiles_at_picture_size ? source_rect : pattern.tile_rect;
    auto tile_step = pattern.tiles_at_picture_size ? source_rect.size() : pattern.tile_step;
    auto scale_x = tile_rect.width() / source_rect.width();
    auto scale_y = tile_rect.height() / source_rect.height();
    SkMatrix matrix;
    matrix.setTranslate(tile_rect.x(), tile_rect.y());
    matrix.preScale(scale_x, scale_y);
    auto transform = to_skia_matrix(pattern.transform);
    matrix.postConcat(transform);
    auto whole_image = !pattern.source_rect.has_value();
    auto sampling = image_sampling(surface().canvas(), image_frame, pattern.scaling_mode, source_rect.size(), tile_rect.size(), whole_image, transform);
    sk_sp<SkColorFilter> color_filter;
    sk_sp<SkShader> gain_map;
    if (image_frame.has_value()) {
        if (pattern.apply_force_dark && image_frame->should_force_dark(pattern.force_dark_as_fill))
            color_filter = force_dark_image_color_filter(pattern.force_dark_as_fill);
        else if (whole_image && !pattern.tiles_at_picture_size)
            gain_map = gain_map_shader_for(*image_frame->frame, paint.image_frame_id, sk_ref_sp(&image), source_rect, to_skia_rect(source_rect), sampling);
    }
    if (gain_map) {
        static NeverDestroyed<sk_sp<SkRuntimeEffect>> effect = [] {
            auto result = SkRuntimeEffect::MakeForShader(SkString(R"(
                uniform shader tile;
                uniform float2 period;
                uniform float2 extent;
                half4 main(float2 p) {
                    if (period.x > 0) p.x = mod(p.x, period.x);
                    if (period.y > 0) p.y = mod(p.y, period.y);
                    if ((period.x > 0 && p.x >= extent.x) || (period.y > 0 && p.y >= extent.y))
                        return half4(0);
                    return tile.eval(p);
                }
            )"));
            VERIFY(result.effect);
            return move(result.effect);
        }();
        SkRuntimeShaderBuilder builder(effect.get());
        builder.child("tile") = move(gain_map);
        builder.uniform("period") = SkPoint { pattern.repeat.x ? tile_step.width() / scale_x : 0.f, pattern.repeat.y ? tile_step.height() / scale_y : 0.f };
        builder.uniform("extent") = SkPoint { source_rect.width(), source_rect.height() };
        return builder.makeShader(&matrix);
    }
    // A canvas pattern can fill any shape. Any other fill ends at the edges of the tile on an axis with no repeat, and
    // filtering must not blend those edges with transparent black.
    auto mode_without_repeat = pattern.tiles_at_picture_size ? SkTileMode::kDecal : SkTileMode::kClamp;
    auto tile_mode_x = pattern.repeat.x ? SkTileMode::kRepeat : mode_without_repeat;
    auto tile_mode_y = pattern.repeat.y ? SkTileMode::kRepeat : mode_without_repeat;
    if (whole_image && tile_step == tile_rect.size()) {
        auto shader = image.makeShader(tile_mode_x, tile_mode_y, sampling, &matrix);
        return color_filter ? shader->makeWithColorFilter(move(color_filter)) : shader;
    }
    // The transparent part of the picture is the gap between tiles. Keep its bounds fractional:
    // rounding the period to the raster size would accumulate an error across the background.
    SkPictureRecorder tile_recorder;
    auto tile_bounds = SkRect::MakeWH(tile_step.width() / scale_x, tile_step.height() / scale_y);
    SkPaint tile_paint;
    tile_paint.setAntiAlias(true);
    tile_paint.setColorFilter(move(color_filter));
    auto constraint = whole_image ? SkCanvas::kFast_SrcRectConstraint : SkCanvas::kStrict_SrcRectConstraint;
    tile_recorder.beginRecording(tile_bounds)->drawImageRect(&image, to_skia_rect(source_rect), SkRect::MakeWH(source_rect.width(), source_rect.height()), sampling, &tile_paint, constraint);
    return tile_recorder.finishRecordingAsPicture()->makeShader(tile_mode_x, tile_mode_y, sampling.filter, &matrix, &tile_bounds);
}

static SkColor4f color4f(Gfx::Color color, PainterOptions const& options)
{
    return options.colors_are_in_surface_color_space ? to_skia_color4f(color) : SkColor4f::FromColor(to_skia_color(color));
}

Optional<SkPaint> SkiaPainter::skia_paint_of(RustFFI::FfiPaint const& fill_paint)
{
    SkPaint paint;
    paint.setAntiAlias(fill_paint.anti_aliased);
    sk_sp<SkShader> shader;
    switch (fill_paint.source_kind) {
    case RustFFI::PaintSourceKind::Color:
        // The kSrcIn blend also turns color glyphs, which Skia paints in their own colors, into a flat silhouette.
        if (fill_paint.color_glyphs_as_silhouettes)
            paint.setColorFilter(SkColorFilters::Blend(color4f(fill_paint.color, m_options), sk_ref_sp(m_color_space_of_colors), SkBlendMode::kSrcIn));
        else
            paint.setColor(color4f(fill_paint.color, m_options), m_color_space_of_colors);
        break;
    case RustFFI::PaintSourceKind::Gradient:
        shader = gradient_shader(fill_paint.gradient, sk_ref_sp(m_color_space_of_colors));
        paint.setDither(fill_paint.gradient.dithered);
        if (fill_paint.gradient.converts_linear_rgb_to_srgb)
            paint.setColorFilter(SkColorFilters::LinearToSRGBGamma());
        break;
    case RustFFI::PaintSourceKind::ImageFramePattern: {
        auto image_frame = m_resources.image_frame(fill_paint.image_frame_id);
        auto image = image_frame.has_value() ? m_resources.image_of_image_frame(*image_frame->frame, fill_paint.image_frame_id) : nullptr;
        if (!image)
            return {};
        shader = image_pattern_shader(*image, fill_paint, image_frame);
        break;
    }
    case RustFFI::PaintSourceKind::RasterPattern:
        shader = image_pattern_shader(*static_cast<SkImage*>(fill_paint.raster), fill_paint);
        break;
    }
    paint.setAlphaf(paint.getAlphaf() * fill_paint.opacity);
    set_blended_shader(paint, move(shader), fill_paint.blend);
    if (!fill_paint.filter_bytes.is_empty())
        paint.setImageFilter(image_filter_from_bytes(fill_paint.filter_bytes));
    return paint;
}

// Skia scales the blur of a mask filter by how far apart the canvas matrix maps points around the origin of the local
// coordinate system. A matrix with perspective maps them differently across the plane, so under one the blur is scaled
// by how far apart the matrix maps points around the middle of the blurred shape instead.
static sk_sp<SkMaskFilter> blur_mask_filter(SkCanvas const& canvas, float sigma, SkPoint middle_of_blurred_shape)
{
    auto matrix = canvas.getTotalMatrix();
    if (!matrix.hasPerspective())
        return SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, sigma);
    matrix.preTranslate(middle_of_blurred_shape.x(), middle_of_blurred_shape.y());
    return SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, matrix.mapRadius(sigma), false);
}

namespace {

struct UncachedGlyphRun {
    SkFont font;
    Vector<SkGlyphID, 32> glyph_ids;
    Vector<SkPoint, 32> positions;

    SkRect bounds() const
    {
        Vector<SkRect, 32> bounds_of_glyphs;
        bounds_of_glyphs.resize(glyph_ids.size());
        font.getBounds({ glyph_ids.data(), glyph_ids.size() }, { bounds_of_glyphs.data(), bounds_of_glyphs.size() }, nullptr);
        auto bounds = SkRect::MakeEmpty();
        for (size_t i = 0; i < bounds_of_glyphs.size(); ++i)
            bounds.join(bounds_of_glyphs[i].makeOffset(positions[i]));
        return bounds;
    }
};

}

static Optional<UncachedGlyphRun> uncached_glyph_run(Gfx::FFI::FontFacts const& font, RustFFI::GlyphRunDraw const& draw, bool is_canvas_text)
{
    if (font.request.is_invisible)
        return {};
    auto sk_font = skia_font(font, draw.scale, !is_canvas_text && draw.lcd_antialiased);
    if (!sk_font.has_value())
        return {};
    if (!is_canvas_text)
        apply_font_smoothing(*sk_font, draw.font_smoothing);
    // NB: Preserve canvas text's fractional baseline and unhinted outline geometry.
    sk_font->setHinting(SkFontHinting::kNone);
    sk_font->setForceAutoHinting(false);
    sk_font->setBaselineSnap(false);
    // NB: The scale goes on the font rather than the canvas, as it must not scale the paint of the text.
    sk_font->setScaleX(sk_font->getScaleX() * draw.horizontal_scale);
    sk_font->setSkewX(sk_font->getSkewX() * draw.horizontal_scale);

    UncachedGlyphRun run { .font = sk_font.release_value(), .glyph_ids = {}, .positions = {} };
    run.glyph_ids.ensure_capacity(draw.glyphs.size());
    run.positions.ensure_capacity(draw.glyphs.size());
    auto font_ascent = font.metrics.ascent;
    for (auto const& glyph : draw.glyphs) {
        run.glyph_ids.unchecked_append(static_cast<SkGlyphID>(glyph.glyph_id));
        run.positions.unchecked_append({ glyph.position.x() * draw.horizontal_scale * draw.scale, (glyph.position.y() + font_ascent) * draw.scale });
    }
    return run;
}

// A blur is a mask filter rather than a layer where it can be, since Skia caches blurred glyphs the way it caches
// others, and a layer costs a render pass of its own.
static void blur_glyphs(SkCanvas const& canvas, SkPaint& paint, RustFFI::FfiPaint const& glyph_paint, auto bounds_of_glyphs)
{
    auto sigma = glyph_paint.blur_sigma;
    if (sigma <= 0)
        return;
    auto const& matrix = canvas.getTotalMatrix();
    if (glyph_paint.blur_ignores_matrix)
        paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, sigma, false));
    else if (!matrix.hasPerspective() && matrix.mapRadius(sigma) > Gfx::max_mask_filter_blur_sigma)
        paint.setImageFilter(SkImageFilters::Blur(sigma, sigma, nullptr));
    else
        paint.setMaskFilter(blur_mask_filter(canvas, sigma, bounds_of_glyphs().makeOutset(1, 1).center()));
}

void SkiaPainter::draw_glyph_run(RustFFI::GlyphRunDraw const& draw, RustFFI::FfiPaint const& glyph_paint)
{
    auto const* font = m_resources.font(draw.font_id);
    if (draw.glyphs.is_empty() || !font)
        return;
    auto paint = skia_paint_of(glyph_paint);
    if (!paint.has_value())
        return;
    paint->setAntiAlias(draw.stroke_width > 0);
    if (draw.stroke_width > 0) {
        paint->setStyle(SkPaint::kStroke_Style);
        paint->setStrokeWidth(draw.stroke_width);
        paint->setStrokeMiter(4);
    }
    auto& canvas = canvas_for_drawing();
    auto baseline_start = to_skia_point(draw.baseline_start);
    // NB: Cached text blobs are not horizontally scaled, which only canvas text and the rare compressed run of
    //     text-combine-upright are.
    if (m_options.draws_text_unhinted_and_uncached || draw.horizontal_scale != 1.0f) {
        auto run = uncached_glyph_run(*font, draw, m_options.draws_text_unhinted_and_uncached);
        if (!run.has_value())
            return;
        blur_glyphs(canvas, *paint, glyph_paint, [&] { return run->bounds().makeOffset(baseline_start); });
        // NB: Not drawTextBlob(). Skia caches a drawn SkTextBlob once per subpixel origin, and finds a cached entry by
        //     scanning every entry of that blob. Canvas text is often redrawn at moving fractional positions, which
        //     piles up thousands of entries per blob and makes each draw scan all of them.
        canvas.drawGlyphs({ run->glyph_ids.data(), run->glyph_ids.size() }, { run->positions.data(), run->positions.size() }, baseline_start, run->font, *paint);
        return;
    }
    // SkCanvas::drawTextBlob() skips the entire blob if it has more than 2^21 glyphs.
    constexpr size_t max_glyphs_per_blob = 1 << 21;
    bool needs_combined_bounds = draw.glyphs.size() > max_glyphs_per_blob && (glyph_paint.blur_sigma > 0 || paint->getImageFilter());
    Vector<sk_sp<SkTextBlob>> blobs;
    auto bounds = SkRect::MakeEmpty();
    auto remaining = draw.glyphs;
    while (!remaining.is_empty()) {
        auto glyphs = remaining.trim(max_glyphs_per_blob);
        remaining = remaining.slice(glyphs.size());
        auto blob = raster_cache().text_blob(*font, draw.font_id, draw.scale, glyphs, draw.font_smoothing, draw.lcd_antialiased);
        if (!blob)
            continue;
        if (needs_combined_bounds) {
            bounds.join(blob->bounds());
            blobs.append(move(blob));
            continue;
        }
        blur_glyphs(canvas, *paint, glyph_paint, [&] { return blob->bounds().makeOffset(baseline_start); });
        canvas.drawTextBlob(blob.get(), baseline_start.x(), baseline_start.y(), *paint);
    }
    if (blobs.is_empty())
        return;

    bounds.offset(baseline_start);
    blur_glyphs(canvas, *paint, glyph_paint, [&] { return bounds; });

    // Blurring each blob separately would composite overlapping shadows at the breaks between blobs.
    SkAutoCanvasRestore restore(&canvas, false);
    if (paint->getImageFilter()) {
        SkPaint layer;
        layer.setImageFilter(paint->refImageFilter());
        layer.setBlender(paint->refBlender());
        canvas.saveLayer(&bounds, &layer);
        paint->setImageFilter(nullptr);
        paint->setBlender(nullptr);
    }
    for (auto const& blob : blobs)
        canvas.drawTextBlob(blob.get(), baseline_start.x(), baseline_start.y(), *paint);
}

void SkiaPainter::bounds_of_glyph_run(RustFFI::GlyphRunDraw const& draw, Gfx::FloatRect& bounds)
{
    auto const* font = m_resources.font(draw.font_id);
    auto run = font ? uncached_glyph_run(*font, draw, m_options.draws_text_unhinted_and_uncached) : Optional<UncachedGlyphRun> {};
    if (!run.has_value())
        return;
    auto skia_bounds = run->bounds().makeOffset(to_skia_point(draw.baseline_start));
    bounds = { skia_bounds.x(), skia_bounds.y(), skia_bounds.width(), skia_bounds.height() };
}

static void draw_shape(SkCanvas& canvas, RustFFI::FfiShape const& shape, SkPaint& paint, RustFFI::FfiPaint const& fill_paint)
{
    auto blur_sigma = fill_paint.blur_sigma;
    auto blurred = [&](SkPoint middle_of_shape) -> SkPaint const& {
        if (blur_sigma > 0 && fill_paint.blur_ignores_matrix)
            paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, blur_sigma, false));
        else if (blur_sigma > 0)
            paint.setMaskFilter(blur_mask_filter(canvas, blur_sigma, middle_of_shape));
        return paint;
    };
    switch (shape.kind) {
    case RustFFI::ShapeKind::EverythingInsideClip:
        canvas.drawPaint(paint);
        return;
    case RustFFI::ShapeKind::Rect:
        canvas.drawRect(to_skia_rect(shape.rect), blurred(to_skia_rect(shape.rect).center()));
        return;
    case RustFFI::ShapeKind::Path: {
        auto path = Gfx::skia_path_from_serialized_bytes(shape.path_bytes);
        path.setFillType(to_skia_path_fill_type(shape.winding_rule));
        canvas.drawPath(path, blurred(path.getBounds().center()));
        return;
    }
    case RustFFI::ShapeKind::Line:
        canvas.drawLine(to_skia_point(shape.from), to_skia_point(shape.to), blurred((to_skia_point(shape.from) + to_skia_point(shape.to)) * 0.5f));
        return;
    case RustFFI::ShapeKind::Ellipse:
        canvas.drawOval(to_skia_rect(shape.rect), blurred(to_skia_rect(shape.rect).center()));
        return;
    case RustFFI::ShapeKind::RoundedRect: {
        auto rounded_rect = to_skia_rrect(shape.rounded_rect);
        canvas.drawRRect(rounded_rect, blurred(rounded_rect.rect().center()));
        return;
    }
    case RustFFI::ShapeKind::RoundedRectRing: {
        auto outer = to_skia_rrect(shape.rounded_rect);
        auto inner = to_skia_rrect(shape.inner_rounded_rect);
        auto const& outer_bounds = outer.rect();
        auto const& inner_bounds = inner.rect();
        if (blur_sigma == 0 && inner_bounds.left() > outer_bounds.left() && inner_bounds.top() > outer_bounds.top() && inner_bounds.right() < outer_bounds.right() && inner_bounds.bottom() < outer_bounds.bottom()) {
            canvas.drawDRRect(outer, inner, paint);
            return;
        }
        // Skia's GPU drawDRRect leaves ghost edges where the outlines coincide. A single path cancels those edges.
        canvas.drawPath(SkPathBuilder(SkPathFillType::kEvenOdd).addRRect(outer).addRRect(inner).setIsVolatile(true).detach(), blurred(outer_bounds.center()));
        return;
    }
    case RustFFI::ShapeKind::SpreadPath: {
        auto path = Gfx::skia_path_from_serialized_bytes(shape.path_bytes);
        if (shape.spread == 0 && !shape.cut_out_of.has_value()) {
            canvas.drawPath(path, blurred(path.getBounds().center()));
            return;
        }

        SkPaint outline_paint;
        outline_paint.setAntiAlias(paint.isAntiAlias());
        outline_paint.setStyle(SkPaint::kStroke_Style);
        outline_paint.setStrokeWidth(2 * AK::abs(shape.spread));
        outline_paint.setStrokeJoin(SkPaint::kMiter_Join);
        if (shape.spread < 0)
            outline_paint.setBlendMode(SkBlendMode::kDstOut);

        SkRect bounds;
        if (shape.cut_out_of.has_value())
            bounds = to_skia_rect(shape.cut_out_of.value());
        else
            bounds = outline_paint.computeFastBounds(path.getBounds(), &bounds);

        // Combine the shapes in the pixels of a layer. Path operations can take minutes for a path that crosses itself
        // many times.
        SkPaint layer_paint;
        layer_paint.setColorFilter(SkColorFilters::Blend(paint.getColor4f(), nullptr, SkBlendMode::kSrcIn));
        layer_paint.setBlender(paint.refBlender());
        if (blur_sigma > 0)
            layer_paint.setImageFilter(SkImageFilters::Blur(blur_sigma, blur_sigma, nullptr));
        SkAutoCanvasRestore restore(&canvas, false);
        canvas.saveLayer(&bounds, &layer_paint);
        canvas.clipRect(bounds);

        SkPaint shape_paint;
        shape_paint.setAntiAlias(paint.isAntiAlias());
        canvas.drawPath(path, shape_paint);
        if (shape.spread != 0)
            canvas.drawPath(path, outline_paint);
        if (shape.cut_out_of.has_value())
            canvas.drawColor(SK_ColorBLACK, SkBlendMode::kSrcOut);
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

void SkiaPainter::fill(RustFFI::FfiShape const& shape, RustFFI::FfiPaint const& paint)
{
    if (auto skia_paint = skia_paint_of(paint); skia_paint.has_value())
        draw_shape(canvas_for_drawing(), shape, *skia_paint, paint);
}

void SkiaPainter::stroke(RustFFI::FfiShape const& shape, RustFFI::Stroke const& stroke, RustFFI::FfiPaint const& paint)
{
    auto skia_paint = skia_paint_of(paint);
    if (!skia_paint.has_value())
        return;
    skia_paint->setStyle(SkPaint::Style::kStroke_Style);
    skia_paint->setStrokeWidth(stroke.thickness);
    skia_paint->setStrokeCap(to_skia_cap(stroke.cap_style));
    skia_paint->setStrokeJoin(to_skia_join(stroke.join_style));
    skia_paint->setStrokeMiter(stroke.miter_limit);
    skia_paint->setPathEffect(SkDashPathEffect::Make({ stroke.dash_array.data(), stroke.dash_array.size() }, stroke.dash_offset));
    draw_shape(canvas_for_drawing(), shape, *skia_paint, paint);
}

void SkiaPainter::push_clip(ReplayClip const& clip)
{
    auto& canvas = surface().canvas();
    canvas.save();
    clip_to_rounded_rect(canvas, clip.rect, clip.corner_radii, clip.mode == ClipMode::Difference ? SkClipOp::kDifference : SkClipOp::kIntersect, clip.anti_aliased);
}

void SkiaPainter::push_clip_path(Gfx::PathData const& path, u64 path_identity, Gfx::WindingRule winding_rule)
{
    surface().canvas().save();
    // A path that stays the same keeps one Skia path, so caches that are keyed on it work.
    clip_path(raster_cache().clip_path(path_identity, path), winding_rule, true);
}

void SkiaPainter::clip_path_bytes(ReadonlyBytes path_bytes, Gfx::WindingRule winding_rule, Compositing::ClipMode mode)
{
    auto path = Gfx::skia_path_from_serialized_bytes(path_bytes);
    path.setFillType(to_skia_path_fill_type(winding_rule));
    surface().canvas().clipPath(path, mode == ClipMode::Difference ? SkClipOp::kDifference : SkClipOp::kIntersect, true);
}

void SkiaPainter::push_transform(Gfx::AffineTransform const& transform)
{
    auto& canvas = surface().canvas();
    canvas.save();
    canvas.concat(to_skia_matrix(transform));
}

// Moving a filter from the layer to the draw puts it ahead of antialiasing and clipping. The coverage
// of a pixel can be applied last if the color matrix preserves alpha and doesn't use it to compute RGB.
static RefPtr<SkColorFilter> color_filter_for_single_image(SkImageFilter const& filter)
{
    SkColorFilter* raw_filter = nullptr;
    if (!filter.asAColorFilter(&raw_filter))
        return {};
    sk_sp<SkColorFilter> color_filter { raw_filter };
    float matrix[20];
    if (!color_filter->isAlphaUnchanged() || !color_filter->asAColorMatrix(matrix) || matrix[3] != 0 || matrix[8] != 0 || matrix[13] != 0)
        return {};
    return color_filter.get();
}

// https://drafts.fxtf.org/filter-effects-2/#BackdropFilterProperty
// Skia reads a layer's backdrop from the layer's parent, so the filtered backdrop has to become the
// layer's initial content here, where the layer is opened. The canvas clip is not narrowed to the
// backdrop region, since that would clip the box's overflowing content along with it.
void SkiaPainter::push_layer(ReplayLayer const& layer)
{
    auto& canvas = surface().canvas();
    SkPaint paint;

    if (layer.opacity < 1.0f)
        paint.setAlphaf(layer.opacity);

    if (layer.blend_mode != Gfx::CompositingAndBlendingOperator::Normal)
        paint.setBlender(Gfx::to_skia_blender(layer.blend_mode));

    if (layer.filter_bytes_size) {
        auto filter = layer_image_filter(layer);
        // OPTIMIZATION: With just one image there is nothing to composite before filtering. Keep the
        //               filter on the draw across any inline clips, without an offscreen surface.
        if (layer.filters_single_image && filter) {
            VERIFY(!m_single_image_filter);
            m_single_image_filter = color_filter_for_single_image(*filter);
            if (m_single_image_filter) {
                m_save_count_before_image_filter = canvas.save();
                return;
            }
        }
        paint.setImageFilter(move(filter));
    }
    if (layer.shadow_color.has_value())
        paint.setImageFilter(SkImageFilters::DropShadowOnly(layer.shadow_offset.x(), layer.shadow_offset.y(), layer.shadow_sigma, layer.shadow_sigma, color4f(*layer.shadow_color, m_options), sk_ref_sp(m_color_space_of_colors), nullptr));

    switch (layer.color_filter) {
    case LayerColorFilter::None:
        break;
    case LayerColorFilter::ForceDarkImage:
        paint.setColorFilter(force_dark_image_color_filter());
        break;
    case LayerColorFilter::LuminanceToAlpha:
        paint.setColorFilter(SkLumaColorFilter::Make());
        break;
    }

    if (!layer.backdrop_filter_bytes_size) {
        if (layer.content_bounds.has_value()) {
            auto content_bounds = to_skia_rect(*layer.content_bounds);
            canvas.saveLayer(content_bounds, &paint);
        } else {
            canvas.saveLayer(nullptr, &paint);
        }
        return;
    }

    if (layer.draws_content_onto_canvas_below) {
        // Source-over is associative, so compositing the filtered backdrop in place and painting the
        // content over it gives the same pixels without a layer the size of the clip. The plain save
        // balances the pop that closes the layer.
        canvas.save();
        clip_to_rounded_rect(canvas, layer.backdrop_region, layer.backdrop_corner_radii, SkClipOp::kIntersect);
        canvas.saveLayer(SkCanvas::SaveLayerRec(nullptr, nullptr, backdrop_image_filter(layer, false).get(), 0));
        canvas.restore();
        canvas.restore();
        canvas.save();
        return;
    }

    canvas.saveLayer(SkCanvas::SaveLayerRec(nullptr, &paint, backdrop_image_filter(layer, true).get(), 0));
}

// Replay gives the edge as the clips around the box leave it. What lies beyond the surface cannot be read, so the edge
// stops there too, which keeps a box larger than the surface cheap to read. Skia keeps only whole pixels of a mirroring
// crop, so the edge has to span the pixels it touches; otherwise, a region thinner than a pixel would vanish.
static Gfx::FloatRect backdrop_blur_edge_on_surface(SkCanvas const& canvas, Gfx::FloatRect clipped_region)
{
    auto const& matrix = canvas.getTotalMatrix();
    SkMatrix inverse;
    if (!matrix.invert(&inverse))
        return clipped_region;
    auto edge = to_skia_rect(clipped_region);
    auto surface_bounds = SkRect::Make(canvas.getBaseLayerSize());
    if (matrix.rectStaysRect()) {
        edge = SkRect::Make(matrix.mapRect(edge).roundOut());
        if (!edge.intersect(surface_bounds))
            return {};
        edge = inverse.mapRect(edge);
    } else {
        if (!edge.intersect(inverse.mapRect(surface_bounds)))
            return {};
        // Skia picks the pixels of a turned box in a space of its own, so only their largest possible size is known.
        if (auto scale = matrix.getMinScale(); scale > 0) {
            auto pixel = 1 / scale;
            edge.outset(edge.width() < 2 * pixel ? pixel : 0, edge.height() < 2 * pixel ? pixel : 0);
        }
    }
    return { edge.x(), edge.y(), edge.width(), edge.height() };
}

// With `limited_to_region`, the filtered backdrop is cropped to the rounded region inside the filter graph.
sk_sp<SkImageFilter> SkiaPainter::backdrop_image_filter(ReplayLayer const& layer, bool limited_to_region)
{
    ReadonlyBytes filter_bytes { layer.backdrop_filter_bytes, layer.backdrop_filter_bytes_size };
    Optional<Gfx::FloatRect> blur_edge;
    if (layer.backdrop_blur_edge.has_value())
        blur_edge = backdrop_blur_edge_on_surface(surface().canvas(), *layer.backdrop_blur_edge);
    return raster_cache().backdrop_image_filter(layer, blur_edge, limited_to_region, [&] {
        auto image_filter = image_filter_from_bytes(filter_bytes, blur_edge);
        if (layer.backdrop_base_color.alpha() != 0) {
            auto base = SkImageFilters::Shader(SkShaders::Color(to_skia_color(layer.backdrop_base_color)));
            image_filter = SkImageFilters::Compose(move(image_filter), SkImageFilters::Blend(SkBlendMode::kSrcOver, move(base), nullptr));
        }
        if (limited_to_region) {
            auto region = to_skia_rect(layer.backdrop_region);
            image_filter = SkImageFilters::Crop(region, SkTileMode::kDecal, move(image_filter));
            if (layer.backdrop_corner_radii.has_any_radius()) {
                SkPictureRecorder recorder;
                auto* picture_canvas = recorder.beginRecording(region);
                SkPaint mask_paint;
                mask_paint.setAntiAlias(true);
                mask_paint.setColor(SK_ColorWHITE);
                picture_canvas->drawRRect(to_skia_rrect(layer.backdrop_region, layer.backdrop_corner_radii), mask_paint);
                image_filter = SkImageFilters::Blend(SkBlendMode::kDstIn, move(image_filter), SkImageFilters::Picture(recorder.finishRecordingAsPicture()));
            }
        }
        return image_filter;
    });
}

sk_sp<SkImageFilter> SkiaPainter::layer_image_filter(ReplayLayer const& layer)
{
    ReadonlyBytes filter_bytes { layer.filter_bytes, layer.filter_bytes_size };
    bool filter_has_no_cache_key = layer.filter_cache_key == 0;
    if (filter_has_no_cache_key)
        return image_filter_from_bytes(filter_bytes);
    return raster_cache().layer_image_filter(layer, [&] {
        return image_filter_from_bytes(filter_bytes);
    });
}

sk_sp<SkImageFilter> SkiaPainter::image_filter_from_bytes(ReadonlyBytes filter_bytes, Optional<Gfx::FloatRect> blur_edge)
{
    return Gfx::to_skia_image_filter(filter_bytes, [&](u64 image_id) -> Gfx::DecodedImageFrame const& {
        if (auto image_frame = m_resources.image_frame(ImageFrameResourceId { image_id }); image_frame.has_value())
            return *image_frame->frame;
        // NB: A frame is missing only when WebContent misbehaves, which must not take the compositor down.
        static auto const transparent_frame = MUST(Gfx::DecodedImageFrame::create(*MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 }))));
        return transparent_frame; }, blur_edge);
}

void SkiaPainter::pop()
{
    auto& canvas = surface().canvas();
    canvas.restore();
    if (m_single_image_filter && canvas.getSaveCount() == m_save_count_before_image_filter)
        m_single_image_filter.clear();
}

void SkiaPainter::push_device_space_plane_clip(ReadonlySpan<Gfx::FloatVector3> polygon_vertices)
{
    Vector<SkPoint, 8> polygon_points;
    polygon_points.ensure_capacity(polygon_vertices.size());
    for (auto const& vertex : polygon_vertices)
        polygon_points.unchecked_append({ vertex.x, vertex.y });

    auto& canvas = surface().canvas();
    canvas.save();
    canvas.setMatrix(SkM44());
    clip_path(SkPath::Polygon({ polygon_points.data(), polygon_points.size() }, true), Gfx::WindingRule::Nonzero, false);
}

void SkiaPainter::set_matrix(Gfx::FloatMatrix4x4 const& matrix)
{
    surface().canvas().setMatrix(to_skia_matrix4x4(matrix));
}

void SkiaPainter::clip_path(SkPath path, Gfx::WindingRule winding_rule, bool anti_aliased)
{
    path.setFillType(to_skia_path_fill_type(winding_rule));
    surface().canvas().clipPath(path, anti_aliased);
}

}
