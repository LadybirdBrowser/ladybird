/*
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2024, Lucien Fiorini <lucienfiorini@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/GenericShorthands.h>
#include <AK/Math.h>
#include <Compositor/Canvas2DCommandPlayer.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/FontSkia.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <LibCompositing/CanvasColorSpace.h>
#include <LibCompositing/DisplayList/DisplayListCommand.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/Color.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Font/Font.h>
#include <core/SkBlurTypes.h>
#include <core/SkCanvas.h>
#include <core/SkColorFilter.h>
#include <core/SkColorSpace.h>
#include <core/SkFont.h>
#include <core/SkImage.h>
#include <core/SkMaskFilter.h>
#include <core/SkPaint.h>
#include <core/SkPath.h>
#include <core/SkPathBuilder.h>
#include <core/SkSurface.h>
#include <effects/SkDashPathEffect.h>
#include <effects/SkGradient.h>
#include <effects/SkImageFilters.h>

// NB: GPU canvases share the compositor's Skia context.
struct Gfx::DecodedImageFrameRasterizerData final : public Gfx::RasterizerData {
    sk_sp<SkImage> raster_image;
    sk_sp<SkImage> gpu_image;
};

namespace Compositor {

using namespace Compositing;

ErrorOr<NonnullOwnPtr<Canvas2DCommandPlayer>> Canvas2DCommandPlayer::create(RefPtr<Gfx::SkiaBackendContext> skia_backend_context, Gfx::IntSize size, Gfx::BitmapFormat format, Gfx::AlphaType alpha_type, Gfx::ColorSpace const& color_space, Resolvers resolvers)
{
    auto surface = TRY(Gfx::PaintingSurface::try_create_with_size(size, format, alpha_type, move(skia_backend_context), color_space));
    return make<Canvas2DCommandPlayer>(move(surface), color_space, move(resolvers));
}

Canvas2DCommandPlayer::Canvas2DCommandPlayer(NonnullRefPtr<Gfx::PaintingSurface> surface, Gfx::ColorSpace const& color_space, Resolvers resolvers)
    : m_color_space(color_space)
    , m_surface(move(surface))
    , m_initial_save_count(m_surface->host_canvas().save())
    , m_resolvers(move(resolvers))
{
}

Canvas2DCommandPlayer::~Canvas2DCommandPlayer() = default;

sk_sp<SkImage> Canvas2DCommandPlayer::image_of_frame(Gfx::DecodedImageFrame const& frame) const
{
    auto& images = frame.identity().rasterizer_data().get([] { return make<Gfx::DecodedImageFrameRasterizerData>(); });
    auto skia_backend_context = m_surface->skia_backend_context();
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

NonnullRefPtr<Gfx::PaintingSurface> Canvas2DCommandPlayer::surface() const
{
    return m_surface;
}

void Canvas2DCommandPlayer::clear(Gfx::Color color)
{
    clear_rect({ {}, m_surface->size().to_type<float>() }, color);
}

void Canvas2DCommandPlayer::play_command(DisplayListCommandType command_type, ReadonlyBytes payload)
{
    m_payload = payload;
    switch (command_type) {
#define PLAY_CANVAS_2D_COMMAND(command_type)                                        \
    case DisplayListCommandType::command_type:                                      \
        play_command(read_display_list_object<Compositing::command_type>(payload)); \
        break;
        ENUMERATE_CANVAS_2D_COMMANDS(PLAY_CANVAS_2D_COMMAND)
#undef PLAY_CANVAS_2D_COMMAND
    default:
        // NB: Validation lets only the commands of the canvas 2D stream onto the tape of a canvas.
        VERIFY_NOT_REACHED();
    }
    m_payload = {};
}

ReadonlyBytes Canvas2DCommandPlayer::inline_data(DisplayListDataSpan span) const
{
    return m_payload.slice(span.offset, span.size);
}

// NB: The tape is not aligned for the values of an array span, so they are copied out.
template<typename T>
static Vector<T> inline_objects(ReadonlyBytes bytes)
{
    Vector<T> objects;
    objects.resize(bytes.size() / sizeof(T));
    if (!objects.is_empty())
        __builtin_memcpy(objects.data(), bytes.data(), objects.size() * sizeof(T));
    return objects;
}

SkPath Canvas2DCommandPlayer::path_from(DisplayListDataSpan path_data) const
{
    return Gfx::skia_path_from_serialized_bytes(inline_data(path_data));
}

sk_sp<SkImageFilter> Canvas2DCommandPlayer::image_filter_from(Canvas2DCompositing const& compositing) const
{
    if (!compositing.has_filter)
        return nullptr;
    return Gfx::to_skia_image_filter(inline_data(compositing.filter), [&](u64 id) -> Gfx::DecodedImageFrame const& {
        if (auto const* frame = m_resolvers.image_frame(id))
            return *frame;
        // NB: WebContent hands over every frame a filter draws with the commands, so a frame that isn't there came from
        //     a misbehaving WebContent, and is drawn as nothing rather than taking the compositor down.
        static auto const transparent_frame = MUST(Gfx::DecodedImageFrame::create(*MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 1, 1 }))));
        return transparent_frame;
    });
}

SkColorSpace* Canvas2DCommandPlayer::surface_color_space() const
{
    return m_surface->host_view(RustFFI::SurfaceAccess::Write).imageInfo().colorSpace();
}

Optional<SkPaint> Canvas2DCommandPlayer::paint_from(Canvas2DPaint const& style, Canvas2DCompositing const& compositing) const
{
    SkPaint paint;
    auto* color_space = surface_color_space();

    auto set_shader_with_color_stops = [&](auto make_shader) {
        auto stop_colors = inline_objects<Gfx::Color>(inline_data(style.color_stops.colors));
        auto positions = inline_objects<float>(inline_data(style.color_stops.positions));
        // https://html.spec.whatwg.org/multipage/canvas.html#gradients
        // When there are no stops, the gradient is transparent black.
        if (stop_colors.is_empty()) {
            paint.setColor(SK_ColorTRANSPARENT);
            return;
        }
        Vector<SkColor4f> colors;
        colors.ensure_capacity(stop_colors.size());
        for (auto const& color : stop_colors)
            colors.unchecked_append(Gfx::to_skia_color4f(color));
        SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { positions.data(), positions.size() }, SkTileMode::kClamp, sk_ref_sp(color_space) }, {} };
        paint.setShader(make_shader(gradient));
    };

    switch (style.kind) {
    case Canvas2DPaintKind::Color:
        paint.setColor(Gfx::to_skia_color4f(style.color), color_space);
        break;
    case Canvas2DPaintKind::LinearGradient: {
        // https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-createlineargradient
        // If x0 = x1 and y0 = y1, then the linear gradient must paint nothing.
        if (style.start_point == style.end_point) {
            paint.setColor(SK_ColorTRANSPARENT);
            break;
        }
        Array points { Gfx::to_skia_point(style.start_point), Gfx::to_skia_point(style.end_point) };
        set_shader_with_color_stops([&](SkGradient const& gradient) {
            return SkShaders::LinearGradient(points.data(), gradient);
        });
        break;
    }
    case Canvas2DPaintKind::RadialGradient:
        // https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-createradialgradient
        // 1. If x0 = x1 and y0 = y1 and r0 = r1, then the radial gradient must paint nothing. Return.
        if (style.start_point == style.end_point && style.start_radius == style.end_radius) {
            paint.setColor(SK_ColorTRANSPARENT);
            break;
        }
        set_shader_with_color_stops([&](SkGradient const& gradient) {
            return SkShaders::TwoPointConicalGradient(Gfx::to_skia_point(style.start_point), style.start_radius, Gfx::to_skia_point(style.end_point), style.end_radius, gradient);
        });
        break;
    case Canvas2DPaintKind::ConicGradient: {
        // NB: The angles of a Skia sweep gradient pick where its colors start and end, and every angle outside of them
        //     takes the color of the nearest end. So the gradient is rotated to its start angle instead.
        SkMatrix rotation_to_start_angle;
        rotation_to_start_angle.setRotate(AK::to_degrees(style.start_angle), style.start_point.x(), style.start_point.y());
        set_shader_with_color_stops([&](SkGradient const& gradient) {
            return SkShaders::SweepGradient(Gfx::to_skia_point(style.start_point), 0, 360, gradient, &rotation_to_start_angle);
        });
        break;
    }
    case Canvas2DPaintKind::Pattern: {
        if (!style.pattern_has_image)
            break;
        auto const* frame = m_resolvers.image_frame(style.pattern_image_id.value());
        if (!frame)
            return {};
        auto image = image_of_frame(*frame);
        if (!image)
            break;

        auto repeat_x = first_is_one_of(style.pattern_repetition, Canvas2DPatternRepetition::Repeat, Canvas2DPatternRepetition::RepeatX);
        auto repeat_y = first_is_one_of(style.pattern_repetition, Canvas2DPatternRepetition::Repeat, Canvas2DPatternRepetition::RepeatY);

        // FIXME: Honor the image smoothing quality.
        SkSamplingOptions sampling_options { style.pattern_smoothing_disabled ? SkFilterMode::kNearest : SkFilterMode::kLinear };
        Optional<SkMatrix> pattern_matrix;
        if (style.pattern_transform.has_value())
            pattern_matrix = Gfx::to_skia_matrix(*style.pattern_transform);
        paint.setShader(image->makeShader(
            repeat_x ? SkTileMode::kRepeat : SkTileMode::kDecal,
            repeat_y ? SkTileMode::kRepeat : SkTileMode::kDecal,
            sampling_options,
            pattern_matrix.has_value() ? &pattern_matrix.value() : nullptr));
        break;
    }
    }

    paint.setAlphaf(paint.getAlphaf() * compositing.global_alpha);
    paint.setImageFilter(image_filter_from(compositing));
    return paint;
}

// NB: These operators change the destination even where the source is fully transparent, which makes them affect
//     pixels that the source does not cover.
static bool affects_pixels_not_covered_by_source(Gfx::CompositingAndBlendingOperator compositing_and_blending_operator)
{
    return first_is_one_of(compositing_and_blending_operator,
        Gfx::CompositingAndBlendingOperator::Copy,
        Gfx::CompositingAndBlendingOperator::SourceIn,
        Gfx::CompositingAndBlendingOperator::SourceOut,
        Gfx::CompositingAndBlendingOperator::DestinationIn,
        Gfx::CompositingAndBlendingOperator::DestinationATop);
}

// What a draw tells draw_with_compositing about the shape that its callback paints.
struct DrawnShape {
    // The bounds of the shape before the paint strokes or filters it, in the coordinates of the current transformation
    // matrix.
    Optional<SkRect> bounds;
    // The fill or the stroke of one path reaches each pixel one time only. Glyphs can overlap, and an image has an
    // alpha of its own in each pixel.
    bool is_one_path { false };
    bool is_one_glyph { false };
};

// The rect of the output bitmap that holds all that a draw paints, if it is known.
static Optional<SkRect> bitmap_rect_of_draw(SkMatrix const& matrix, SkPaint const& paint, DrawnShape const& shape)
{
    // FIXME: Find the rect of a draw that has a filter.
    if (!shape.bounds.has_value() || paint.getImageFilter() || !paint.canComputeFastBounds())
        return {};
    SkRect storage;
    auto rect = matrix.mapRect(paint.computeFastBounds(*shape.bounds, &storage));
    if (!rect.isFinite())
        return {};
    // NB: Antialiasing can reach into the pixels around the shape.
    rect.outset(1, 1);
    return rect;
}

// A shadow without blur of one path in one color is the same path in the color of the shadow, moved by the offset of
// the shadow.
static bool shadow_is_moved_path(Canvas2DCompositing const& compositing, SkPaint const& paint, DrawnShape const& shape)
{
    auto const& shadow = compositing.shadow;
    // NB: With an offset of whole pixels, the path drawn at the offset has the same edges as a layer moved by the
    //     offset. With an operator other than source-over, a pixel that the path covers partly can blend differently
    //     from the same pixel of a layer.
    return shape.is_one_path
        && shadow.blur == 0
        && shadow.offset_x == AK::round(shadow.offset_x)
        && shadow.offset_y == AK::round(shadow.offset_y)
        && first_is_one_of(compositing.compositing_and_blending_operator, Gfx::CompositingAndBlendingOperator::Normal, Gfx::CompositingAndBlendingOperator::SourceOver)
        && !paint.getShader()
        && !paint.getImageFilter();
}

// A blurred shadow of one path or of one glyph in one color is the same geometry blurred by a mask filter, which costs no
// layer. The blurs of several glyphs would composite where they meet rather than blur as one shape, and a mask filter
// blurs the geometry before a shader gives it its alpha.
static bool blurred_shadow_is_blurred_geometry(Canvas2DCompositing const& compositing, SkPaint const& paint, DrawnShape const& shape)
{
    return (shape.is_one_path || shape.is_one_glyph)
        && compositing.shadow.blur > 0
        && compositing.shadow.blur / 2 <= Gfx::max_mask_filter_blur_sigma
        && first_is_one_of(compositing.compositing_and_blending_operator, Gfx::CompositingAndBlendingOperator::Normal, Gfx::CompositingAndBlendingOperator::SourceOver)
        && !paint.getShader()
        && !paint.getColorFilter()
        && !paint.getImageFilter();
}

// https://html.spec.whatwg.org/multipage/canvas.html#drawing-model
template<typename Callback>
static void draw_with_compositing(SkCanvas& canvas, SkPaint& paint, Canvas2DCompositing const& compositing, DrawnShape const& shape, Callback draw)
{
    auto compositing_and_blending_operator = compositing.compositing_and_blending_operator;
    auto draw_filtered = [&](SkCanvas& target, SkPaint const& source_paint) {
        if (!compositing.filter_in_bitmap_space || !source_paint.getImageFilter()) {
            draw(target, source_paint);
            return;
        }

        // https://html.spec.whatwg.org/multipage/canvas.html#filters
        // Filter coordinates are not affected by the current transformation matrix.
        auto matrix = target.getTotalMatrix();
        target.save();
        target.resetMatrix();
        SkPaint layer_paint;
        layer_paint.setImageFilter(source_paint.refImageFilter());
        layer_paint.setBlender(source_paint.refBlender());
        target.saveLayer(nullptr, &layer_paint);
        target.setMatrix(matrix);
        auto unfiltered_paint = source_paint;
        unfiltered_paint.setImageFilter(nullptr);
        unfiltered_paint.setBlender(nullptr);
        draw(target, unfiltered_paint);
        target.restore();
        target.restore();
    };

    // 5. When shadows are drawn, render the shadow from image B, using the current shadow styles, creating image C.
    // 6. When shadows are drawn, composite C within the clipping region over the current output bitmap using the
    //    current compositing and blending operator.
    if (compositing.has_shadow && shadow_is_moved_path(compositing, paint, shape)) {
        // NB: The current transformation matrix does not affect the offset of a shadow, so the offset is applied
        //     after the matrix. The shadow takes the alpha of image B, which is the alpha of the paint.
        auto const& shadow = compositing.shadow;
        auto shadow_matrix = canvas.getTotalMatrix();
        shadow_matrix.postTranslate(shadow.offset_x, shadow.offset_y);
        auto shadow_paint = paint;
        shadow_paint.setColor(Gfx::to_skia_color4f(shadow.color), canvas.imageInfo().colorSpace());
        shadow_paint.setAlphaf(shadow_paint.getAlphaf() * paint.getAlphaf());
        canvas.save();
        canvas.setMatrix(shadow_matrix);
        draw(canvas, shadow_paint);
        canvas.restore();
    } else if (compositing.has_shadow && blurred_shadow_is_blurred_geometry(compositing, paint, shape)) {
        // NB: The current transformation matrix affects neither the offset nor the blur of a shadow, so the offset is
        //     applied after the matrix, and the blur ignores it. The kSrcIn blend gives the shadow the alpha of image B.
        auto const& shadow = compositing.shadow;
        auto shadow_matrix = canvas.getTotalMatrix();
        shadow_matrix.postTranslate(shadow.offset_x, shadow.offset_y);
        auto shadow_paint = paint;
        shadow_paint.setColorFilter(SkColorFilters::Blend(Gfx::to_skia_color4f(shadow.color), sk_ref_sp(canvas.imageInfo().colorSpace()), SkBlendMode::kSrcIn));
        shadow_paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, shadow.blur / 2, false));
        canvas.save();
        canvas.setMatrix(shadow_matrix);
        draw(canvas, shadow_paint);
        canvas.restore();
    } else if (compositing.has_shadow) {
        // NB: The current transformation matrix does not affect the offset and the blur of a shadow, so the source is
        //     drawn into a layer whose filter makes the shadow in the coordinates of the canvas. The paint carries the
        //     global alpha and the filter of the context, so the layer holds image B.
        auto const& shadow = compositing.shadow;
        auto matrix = canvas.getTotalMatrix();
        // NB: A layer without bounds is as large as the clipping region, which makes each draw that casts a shadow
        //     cost as much as a draw that fills the canvas. The layer only has to hold image B, and Skia maps the
        //     bounds of the layer through the filter to find where the shadow lands. An operator that also affects
        //     the pixels that the shadow does not cover needs the layer to span the clipping region.
        Optional<SkRect> layer_bounds;
        if (!affects_pixels_not_covered_by_source(compositing_and_blending_operator))
            layer_bounds = bitmap_rect_of_draw(matrix, paint, shape);
        canvas.save();
        canvas.resetMatrix();
        auto sigma = shadow.blur / 2;
        SkPaint shadow_layer_paint;
        shadow_layer_paint.setImageFilter(SkImageFilters::DropShadowOnly(shadow.offset_x, shadow.offset_y, sigma, sigma, Gfx::to_skia_color4f(shadow.color), sk_ref_sp(canvas.imageInfo().colorSpace()), nullptr));
        shadow_layer_paint.setBlender(Gfx::to_skia_blender(compositing_and_blending_operator));
        canvas.saveLayer(layer_bounds.has_value() ? &layer_bounds.value() : nullptr, &shadow_layer_paint);
        canvas.setMatrix(matrix);
        draw_filtered(canvas, paint);
        canvas.restore();
        canvas.restore();
    }

    // 7. Composite B within the clipping region over the current output bitmap using the current compositing and
    //    blending operator.
    // NB: A Skia blend mode only touches the pixels that a draw covers. For the operators that also affect uncovered
    //     pixels, the source is drawn into a transparent layer, which is then composited onto all of the destination
    //     inside the clip.
    if (!affects_pixels_not_covered_by_source(compositing_and_blending_operator)) {
        paint.setBlender(Gfx::to_skia_blender(compositing_and_blending_operator));
        draw_filtered(canvas, paint);
        return;
    }

    SkPaint layer_paint;
    layer_paint.setBlender(Gfx::to_skia_blender(compositing_and_blending_operator));
    canvas.saveLayer(nullptr, &layer_paint);
    draw_filtered(canvas, paint);
    canvas.restore();
}

// https://html.spec.whatwg.org/multipage/canvas.html#trace-a-path
static SkPath prune_path_for_stroking(SkPath const& path)
{
    // 2. Prune all zero-length line segments from path.
    // 3. Remove from path any subpaths containing no lines (i.e. subpaths with just one point).
    // NB: Skia strokes a zero-length segment with caps, so such segments and the subpaths that are left with no
    //     lines are removed before the path is stroked.
    auto is_zero_length = [](SkSpan<SkPoint const> points) {
        for (size_t i = 1; i < points.size(); ++i) {
            if (points[i] != points[0])
                return false;
        }
        return true;
    };

    SkPathBuilder builder(path.getFillType());
    bool subpath_has_lines = false;
    auto iterator = path.iter();
    while (auto record = iterator.next()) {
        auto points = record->fPoints;
        switch (record->fVerb) {
        case SkPathVerb::kMove:
            subpath_has_lines = false;
            continue;
        case SkPathVerb::kClose:
            if (subpath_has_lines)
                builder.close();
            subpath_has_lines = false;
            continue;
        case SkPathVerb::kLine:
        case SkPathVerb::kQuad:
        case SkPathVerb::kConic:
        case SkPathVerb::kCubic:
            break;
        }

        if (is_zero_length(points))
            continue;
        if (!subpath_has_lines) {
            builder.moveTo(points[0]);
            subpath_has_lines = true;
        }
        switch (record->fVerb) {
        case SkPathVerb::kLine:
            builder.lineTo(points[1]);
            break;
        case SkPathVerb::kQuad:
            builder.quadTo(points[1], points[2]);
            break;
        case SkPathVerb::kConic:
            builder.conicTo(points[1], points[2], record->conicWeight());
            break;
        case SkPathVerb::kCubic:
            builder.cubicTo(points[1], points[2], points[3]);
            break;
        default:
            VERIFY_NOT_REACHED();
        }
    }
    return builder.detach();
}

void Canvas2DCommandPlayer::play_command(Canvas2DFillPath const& command)
{
    auto path = path_from(command.path_data);
    path.setFillType(Gfx::to_skia_path_fill_type(command.winding_rule));
    auto paint = paint_from(command.paint, command.compositing);
    if (!paint.has_value())
        return;
    paint->setAntiAlias(true);
    draw_with_compositing(m_surface->host_canvas(), *paint, command.compositing, { .bounds = path.getBounds(), .is_one_path = true }, [&](SkCanvas& canvas, SkPaint const& paint) {
        canvas.drawPath(path, paint);
    });
}

void Canvas2DCommandPlayer::play_command(Canvas2DStrokePath const& command)
{
    // Skia treats zero thickness as a special case and will draw a hairline, while we want to draw nothing.
    if (command.thickness <= 0)
        return;

    auto path = prune_path_for_stroking(path_from(command.path_data));
    auto dash_array = inline_objects<float>(inline_data(command.dash_array));
    auto paint = paint_from(command.paint, command.compositing);
    if (!paint.has_value())
        return;
    paint->setAntiAlias(true);
    paint->setStyle(SkPaint::Style::kStroke_Style);
    paint->setStrokeWidth(command.thickness);
    paint->setStrokeCap(Gfx::to_skia_cap(command.cap_style));
    paint->setStrokeJoin(Gfx::to_skia_join(command.join_style));
    paint->setStrokeMiter(command.miter_limit);
    paint->setPathEffect(SkDashPathEffect::Make({ dash_array.data(), dash_array.size() }, command.dash_offset));
    draw_with_compositing(m_surface->host_canvas(), *paint, command.compositing, { .bounds = path.getBounds(), .is_one_path = true }, [&](SkCanvas& canvas, SkPaint const& paint) {
        canvas.drawPath(path, paint);
    });
}

void Canvas2DCommandPlayer::play_command(Canvas2DDrawGlyphRuns const& command)
{
    if (!m_resolvers.font)
        return;
    auto paint = paint_from(command.paint, command.compositing);
    if (!paint.has_value())
        return;

    struct SkiaGlyphRun {
        SkFont font;
        Vector<SkGlyphID, 32> glyph_ids;
        Vector<SkPoint, 32> glyph_positions;
    };

    auto tape_glyphs = inline_objects<DisplayListGlyph>(inline_data(command.glyphs));
    auto tape_runs = inline_objects<Canvas2DGlyphRun>(inline_data(command.runs));
    Vector<SkiaGlyphRun, 2> skia_runs;
    skia_runs.ensure_capacity(tape_runs.size());
    size_t first_glyph = 0;
    for (auto const& run : tape_runs) {
        // NB: The tape validation guarantees that the runs split the glyphs exactly.
        auto run_glyphs = tape_glyphs.span().slice(first_glyph, run.glyph_count);
        first_glyph += run.glyph_count;
        auto const* font = m_resolvers.font(run.font_id.value());
        if (!font || run_glyphs.is_empty() || font->is_invisible())
            continue;

        auto sk_font = skia_font(*font, 1);
        if (!sk_font.has_value())
            continue;

        SkiaGlyphRun skia_run { .font = sk_font.release_value(), .glyph_ids = {}, .glyph_positions = {} };

        // NB: Preserve canvas text's fractional baseline and unhinted outline geometry.
        skia_run.font.setHinting(SkFontHinting::kNone);
        skia_run.font.setForceAutoHinting(false);
        skia_run.font.setBaselineSnap(false);

        // NB: The scale goes on the font rather than the canvas, as it must not scale the paint of the text.
        skia_run.font.setScaleX(skia_run.font.getScaleX() * command.horizontal_scale);

        skia_run.glyph_ids.ensure_capacity(run_glyphs.size());
        skia_run.glyph_positions.ensure_capacity(run_glyphs.size());
        auto font_ascent = font->pixel_metrics().ascent;
        for (auto const& glyph : run_glyphs) {
            skia_run.glyph_ids.unchecked_append(static_cast<SkGlyphID>(glyph.glyph_id));
            skia_run.glyph_positions.unchecked_append({ glyph.position.x() * command.horizontal_scale, glyph.position.y() + font_ascent });
        }
        skia_runs.unchecked_append(move(skia_run));
    }

    size_t glyph_count = 0;
    for (auto const& run : skia_runs)
        glyph_count += run.glyph_ids.size();

    // NB: Only the layer of a shadow uses the bounds of the glyphs.
    Optional<SkRect> glyph_bounds;
    if (command.compositing.has_shadow) {
        auto bounds = SkRect::MakeEmpty();
        Vector<SkRect, 32> bounds_of_glyphs;
        for (auto const& run : skia_runs) {
            bounds_of_glyphs.resize(run.glyph_ids.size());
            run.font.getBounds({ run.glyph_ids.data(), run.glyph_ids.size() }, { bounds_of_glyphs.data(), bounds_of_glyphs.size() }, nullptr);
            for (size_t i = 0; i < bounds_of_glyphs.size(); ++i)
                bounds.join(bounds_of_glyphs[i].makeOffset(run.glyph_positions[i]));
        }
        glyph_bounds = bounds.makeOffset(Gfx::to_skia_point(command.translation));
    }

    // NB: Not drawTextBlob(). Skia caches a drawn SkTextBlob once per subpixel origin, and finds a cached entry by
    //     scanning every entry of that blob. Canvas text is often redrawn at moving fractional positions, which
    //     piles up thousands of entries per blob and makes each draw scan all of them.
    draw_with_compositing(m_surface->host_canvas(), *paint, command.compositing, { .bounds = glyph_bounds, .is_one_glyph = glyph_count == 1 }, [&](SkCanvas& canvas, SkPaint const& paint) {
        auto draw_runs = [&](SkPaint const& run_paint) {
            for (auto const& run : skia_runs)
                canvas.drawGlyphs({ run.glyph_ids.data(), run.glyph_ids.size() }, { run.glyph_positions.data(), run.glyph_positions.size() }, Gfx::to_skia_point(command.translation), run.font, run_paint);
        };

        if (skia_runs.size() <= 1 || !paint.getImageFilter()) {
            draw_runs(paint);
            return;
        }

        // NB: The filter of the context applies to the text as a whole, so it goes on a layer that holds all runs.
        //     Otherwise, what the filter makes of one run would land on top of the other runs.
        SkPaint layer_paint;
        layer_paint.setImageFilter(paint.refImageFilter());
        layer_paint.setBlender(paint.refBlender());
        SkPaint run_paint = paint;
        run_paint.setImageFilter(nullptr);
        run_paint.setBlender(nullptr);
        canvas.saveLayer(nullptr, &layer_paint);
        draw_runs(run_paint);
        canvas.restore();
    });
}

void Canvas2DCommandPlayer::clear_rect(Gfx::FloatRect const& rect, Gfx::Color color)
{
    auto& canvas = m_surface->host_canvas();
    canvas.save();
    canvas.clipRect(Gfx::to_skia_rect(rect));
    SkPaint paint;
    paint.setColor(Gfx::to_skia_color4f(color), surface_color_space());
    paint.setBlendMode(SkBlendMode::kSrc);
    canvas.drawPaint(paint);
    canvas.restore();
}

void Canvas2DCommandPlayer::play_command(Canvas2DClearRect const& command)
{
    clear_rect(command.rect, command.color);
}

void Canvas2DCommandPlayer::play_command(Canvas2DDrawImageFrame const& command)
{
    auto const* frame = m_resolvers.image_frame(command.frame_id.value());
    if (!frame)
        return;
    auto image = image_of_frame(*frame);
    if (!image)
        return;
    draw_image(*image, command.dst_rect, command.src_rect, command.scaling_mode, command.compositing);
}

void Canvas2DCommandPlayer::play_command(Canvas2DDrawCanvas const& command)
{
    if (!m_resolvers.canvas_surface)
        return;

    auto source = m_resolvers.canvas_surface(command.source_canvas_id.value());
    if (!source.surface)
        return;

    auto image = source.surface->host_image_snapshot();
    if (!image)
        return;
    draw_image(*image, command.dst_rect, command.src_rect, command.scaling_mode, command.compositing);

    if (source.is_drawn_outside_skia) {
        if (auto skia_backend_context = m_surface->skia_backend_context())
            skia_backend_context->flush_and_submit(*m_surface);
    }
}

void Canvas2DCommandPlayer::play_command(Canvas2DDrawVideoFrame const& command)
{
    if (!m_resolvers.video_frame_image)
        return;
    Gfx::IntSize picture_size;
    auto image = m_resolvers.video_frame_image(command.video_sink_handle, command.generation, picture_size);
    if (!image)
        return;

    // https://html.spec.whatwg.org/multipage/canvas.html#drawing-images
    // "When the source rectangle is outside the source image, the source rectangle must be clipped to the source
    // image and the destination rectangle must be clipped in the same proportion."
    // NB: The image of a decoder's surface holds whatever the decoder left around the picture, and the renderer that
    //     sent the rectangle is not trusted to keep within the picture.
    auto src_rect = command.src_rect;
    auto dst_rect = command.dst_rect;
    if (!isfinite(src_rect.x()) || !isfinite(src_rect.y()) || !isfinite(src_rect.width()) || !isfinite(src_rect.height()))
        return;
    auto clipped_src_rect = src_rect.intersected(Gfx::FloatRect { 0, 0, static_cast<float>(picture_size.width()), static_cast<float>(picture_size.height()) });
    if (clipped_src_rect.is_empty())
        return;
    auto horizontal_scale = dst_rect.width() / src_rect.width();
    auto vertical_scale = dst_rect.height() / src_rect.height();
    Gfx::FloatRect clipped_dst_rect {
        dst_rect.x() + ((clipped_src_rect.x() - src_rect.x()) * horizontal_scale),
        dst_rect.y() + ((clipped_src_rect.y() - src_rect.y()) * vertical_scale),
        clipped_src_rect.width() * horizontal_scale,
        clipped_src_rect.height() * vertical_scale,
    };
    draw_image(*image, clipped_dst_rect, clipped_src_rect, command.scaling_mode, command.compositing);
}

void Canvas2DCommandPlayer::draw_image(SkImage const& image, Gfx::FloatRect const& dst_rect, Gfx::FloatRect const& src_rect, Gfx::ScalingMode scaling_mode, Canvas2DCompositing const& compositing)
{
    SkPaint paint;
    paint.setImageFilter(image_filter_from(compositing));
    paint.setAlpha(static_cast<u8>(compositing.global_alpha * 255));

    draw_with_compositing(m_surface->host_canvas(), paint, compositing, { .bounds = Gfx::to_skia_rect(dst_rect) }, [&](SkCanvas& canvas, SkPaint const& paint) {
        canvas.drawImageRect(
            &image,
            Gfx::to_skia_rect(src_rect),
            Gfx::to_skia_rect(dst_rect),
            Gfx::to_skia_sampling_options(scaling_mode),
            &paint,
            SkCanvas::kStrict_SrcRectConstraint);
    });
}

// NB: The commands that change the state of the canvas touch no pixels, so they do not need to make the pixels in memory current.
void Canvas2DCommandPlayer::play_command(Canvas2DSetTransform const& command)
{
    m_surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas()->setMatrix(Gfx::to_skia_matrix(command.transform));
}

void Canvas2DCommandPlayer::play_command(Canvas2DSave const&)
{
    m_surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas()->save();
}

void Canvas2DCommandPlayer::play_command(Canvas2DRestore const&)
{
    m_surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas()->restore();
}

void Canvas2DCommandPlayer::play_command(Canvas2DClipPath const& command)
{
    auto path = path_from(command.path_data);
    path.setFillType(Gfx::to_skia_path_fill_type(command.winding_rule));
    m_surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas()->clipPath(path, SkClipOp::kIntersect, true);
}

void Canvas2DCommandPlayer::play_command(Canvas2DReset const&)
{
    auto& canvas = *m_surface->host_view(RustFFI::SurfaceAccess::Draw).getCanvas();
    canvas.restoreToCount(m_initial_save_count);
    canvas.save();
}

void Canvas2DCommandPlayer::play_command(Canvas2DClearCanvas const& command)
{
    auto size = m_surface->size();
    if (size.is_empty())
        return;

    static constexpr int max_strip_height = 64;
    auto strip_height = min(size.height(), max_strip_height);
    auto strip_or_error = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { size.width(), strip_height });
    if (strip_or_error.is_error())
        return;
    auto strip = strip_or_error.release_value();
    auto alpha = command.color.alpha();
    auto premultiply = [alpha](u8 channel) { return static_cast<u8>((channel * alpha + 127) / 255); };
    auto pixel = Gfx::Color(premultiply(command.color.red()), premultiply(command.color.green()), premultiply(command.color.blue()), alpha).value();
    for (int y = 0; y < strip_height; ++y) {
        auto* scanline = strip->scanline(y);
        for (int x = 0; x < size.width(); ++x)
            scanline[x] = pixel;
    }

    for (int y = 0; y < size.height(); y += strip_height)
        m_surface->write_host_pixels(*strip, { 0, y }, m_color_space);
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-context-2d-putimagedata
void Canvas2DCommandPlayer::play_command(Canvas2DPutImageFrame const& command)
{
    // NB: putImageData() sets the pixels of the output bitmap, so they are written to the surface directly, without
    //     the current transformation matrix, the clipping region, or compositing.
    auto const* frame = m_resolvers.image_frame(command.frame_id.value());
    if (!frame)
        return;
    m_surface->write_host_pixels(*frame->bitmap_sharing_pixels(), command.position, frame->color_space());
}

void Canvas2DCommandPlayer::play_command(Canvas2DPutPixels const& command)
{
    auto pixels = inline_objects<Gfx::RawPixel>(inline_data(command.pixels));
    auto bitmap = Gfx::Bitmap::create_wrapper(Gfx::BitmapFormat::RGBA8888, Gfx::AlphaType::Unpremultiplied, command.size,
        static_cast<size_t>(command.size.width()) * sizeof(Gfx::RawPixel), pixels.data());
    if (bitmap.is_error())
        return;
    auto color_space = Compositing::gfx_color_space_for(static_cast<Web::Bindings::PredefinedColorSpace>(to_underlying(command.color_space)));
    m_surface->write_host_pixels(*bitmap.release_value(), command.position, color_space);
}

}
