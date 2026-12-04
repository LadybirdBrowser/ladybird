/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringHash.h>
#include <AK/TemporaryChange.h>
#include <AK/Time.h>
#include <core/SkBitmap.h>
#include <core/SkBlurTypes.h>
#include <core/SkCanvas.h>
#include <core/SkColorFilter.h>
#include <core/SkColorSpace.h>
#include <core/SkMaskFilter.h>
#include <core/SkPath.h>
#include <core/SkPathBuilder.h>
#include <core/SkPathEffect.h>
#include <core/SkPathUtils.h>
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
#include <pathops/SkPathOps.h>

#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/DisplayListPlayerSkia.h>
#include <Compositor/DisplayListRasterCache.h>
#include <Compositor/GainMapSkia.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaUtils.h>
#include <LibCompositing/DisplayList/DisplayListCommand.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Gradients.h>
#include <private/SkGainmapShader.h>

namespace Compositor {

using namespace Compositing;

struct DisplayListPlayerSkia::RasterState {
    AK_ALLOC_WITH_KMALLOC;

    int base_save_count { 0 };
    SkRect opaque_text_background { SkRect::MakeEmpty() };

    struct TileRaster {
        RustFFI::TileRaster tile;
        RefPtr<Gfx::PaintingSurface> surface;
    };
    Vector<TileRaster, 2> tile_rasters_in_progress;
    // The raster of the tile records that the next command draws with.
    sk_sp<SkImage> tile_raster_for_next_command;

    struct VectorImageInProgress {
        RustFFI::VectorImageReplay replay { RustFFI::VectorImageReplay::Skipped };
        // For an image replayed into a raster:
        DisplayListResourceId vector_image_id {};
        int raster_scale { 1 };
        Gfx::IntRect raster_rect_in_raster_pixels {};
        Gfx::IntRect visible_rect_in_raster_pixels {};
        SkMatrix placement {};
        bool draws_pixel_exact { false };
        bool applies_force_dark { false };
    };
    Vector<VectorImageInProgress, 2> vector_images_in_progress;
};

DisplayListPlayerSkia::DisplayListPlayerSkia(RefPtr<Gfx::SkiaBackendContext> skia_backend_context)
    : m_skia_backend_context(move(skia_backend_context))
    , m_raster_state(make<RasterState>())
{
}

DisplayListPlayerSkia::~DisplayListPlayerSkia() = default;

Gfx::PaintingSurface& DisplayListPlayerSkia::surface() const
{
    return *m_surfaces.last();
}

// The C++ ends of the raster painter the Rust replay drives.
struct DisplayListPlayerSkia::PainterCallbacks {
    static DisplayListPlayerSkia& player(void* context) { return *static_cast<DisplayListPlayerSkia*>(context); }

    static RustFFI::FfiRasterPainter for_player(DisplayListPlayerSkia& player)
    {
        return {
            .context = &player,
            .canvas_matrix = [](void* context) -> Gfx::FloatMatrix4x4 { return PainterCallbacks::player(context).canvas_matrix(); },
            .set_matrix = [](void* context, Gfx::FloatMatrix4x4 const* matrix) { PainterCallbacks::player(context).set_matrix(*matrix); },
            .would_be_fully_clipped_by_painter = [](void* context, Gfx::IntRect rect) -> bool { return PainterCallbacks::player(context).would_be_fully_clipped_by_painter(rect); },
            .device_clip_bounds = [](void* context) -> Gfx::IntRect { return PainterCallbacks::player(context).device_clip_bounds(); },
            .push_clip = [](void* context, ReplayClip const* clip) { PainterCallbacks::player(context).push_clip(*clip); },
            .push_clip_path = [](void* context, Gfx::FFI::PathGeometryData const* path, u64 path_identity, Gfx::WindingRule winding_rule) { PainterCallbacks::player(context).push_clip_path(Gfx::PathData::from_ffi(*path), path_identity, winding_rule); },
            .push_layer = [](void* context, ReplayLayer const* layer) { PainterCallbacks::player(context).push_layer(*layer); },
            .push_mask = [](void* context, ReplayMask const* mask, ReplayLayer const* backdrop) { PainterCallbacks::player(context).push_mask(*mask, backdrop); },
            .begin_mask_content = [](void* context, ReplayMask const* mask) { PainterCallbacks::player(context).begin_mask_content(*mask); },
            .pop_mask = [](void* context) { PainterCallbacks::player(context).pop_mask(); },
            .pop = [](void* context) { PainterCallbacks::player(context).pop(); },
            .push_device_space_plane_clip = [](void* context, Gfx::FloatVector3 const* vertices, size_t vertex_count) { PainterCallbacks::player(context).push_device_space_plane_clip({ vertices, vertex_count }); },
            .push_transform = [](void* context, Gfx::AffineTransform const* transform) { PainterCallbacks::player(context).push_transform(*transform); },
            .push_clip_path_bytes = [](void* context, u8 const* path_bytes, size_t path_bytes_size, Gfx::WindingRule winding_rule, Compositing::ClipMode mode) { PainterCallbacks::player(context).push_clip_path_bytes({ path_bytes, path_bytes_size }, winding_rule, mode); },
            .play_command = [](void* context, DisplayListCommandType command_type, u8 const* command, u8 const* payload, size_t payload_size) { PainterCallbacks::player(context).play_command_bytes(command_type, command, { payload, payload_size }); },
            .fill_rect = [](void* context, RustFFI::ResolvedFillRect const* fill) { PainterCallbacks::player(context).fill_rect(*fill); },
            .fill_rect_with_rounded_corners = [](void* context, RustFFI::ResolvedFillRectWithRoundedCorners const* fill) { PainterCallbacks::player(context).fill_rect_with_rounded_corners(*fill); },
            .paint_scrollbar = [](void* context, PresentedScrollbar const* scrollbar) { PainterCallbacks::player(context).paint_scrollbar(*scrollbar); },
            .draw_composited_context = [](void* context, RustFFI::CompositedContextDraw const* draw) { PainterCallbacks::player(context).draw_composited_context(*draw); },
            .begin_isolated_group = [](void* context, RustFFI::IsolatedGroup const* group) { PainterCallbacks::player(context).begin_isolated_group(*group); },
            .begin_isolated_group_mask = [](void* context, Gfx::MaskKind kind) { PainterCallbacks::player(context).begin_isolated_group_mask(kind); },
            .end_isolated_group_mask = [](void* context) { PainterCallbacks::player(context).end_isolated_group_mask(); },
            .end_isolated_group = [](void* context) { PainterCallbacks::player(context).end_isolated_group(); },
            .begin_tile_raster = [](void* context, RustFFI::TileRaster const* tile) -> bool { return PainterCallbacks::player(context).begin_tile_raster(*tile); },
            .end_tile_raster = [](void* context) { PainterCallbacks::player(context).end_tile_raster(); },
            .begin_vector_image = [](void* context, RustFFI::VectorImagePlacement const* placement, bool requires_direct_replay) { return PainterCallbacks::player(context).begin_vector_image(*placement, requires_direct_replay); },
            .end_vector_image = [](void* context) { PainterCallbacks::player(context).end_vector_image(); },
            .draw_surface = [](void* context, RustFFI::SurfaceDraw const* draw) { PainterCallbacks::player(context).draw_surface(*draw); },
        };
    }
};

RustFFI::FfiRasterPainter DisplayListPlayerSkia::begin_painting(Gfx::PaintingSurface& surface, DrawnFonts const& fonts, DrawnImageFrames const* image_frames, DisplayListRasterCache& raster_cache, OwnedCanvasSurfaces const* canvas_surfaces, CurrentVideoFrame current_video_frame, bool allows_lcd_text, float gain_map_headroom)
{
    VERIFY(m_surfaces.is_empty());
    m_surfaces.append(surface);
    m_fonts = &fonts;
    m_image_frames = image_frames;
    m_raster_cache = &raster_cache;
    m_canvas_surfaces = canvas_surfaces;
    m_allows_lcd_text = allows_lcd_text;
    m_gain_map_headroom = gain_map_headroom;
    m_raster_state->base_save_count = surface.canvas().getSaveCount();
    m_current_video_frame = move(current_video_frame);
    return PainterCallbacks::for_player(*this);
}

void DisplayListPlayerSkia::end_painting()
{
    VERIFY(m_surfaces.size() == 1);
    VERIFY(m_raster_state->tile_rasters_in_progress.is_empty());
    VERIFY(m_raster_state->vector_images_in_progress.is_empty());
    m_raster_state->tile_raster_for_next_command = nullptr;
    m_surfaces.clear();
    m_fonts = nullptr;
    m_image_frames = nullptr;
    m_raster_cache = nullptr;
    m_canvas_surfaces = nullptr;
    m_allows_lcd_text = false;
    m_gain_map_headroom = 1.f;
    m_raster_state->opaque_text_background = SkRect::MakeEmpty();
    m_current_video_frame = nullptr;
}

void DisplayListPlayerSkia::play_command_bytes(DisplayListCommandType command_type, u8 const* command, ReadonlyBytes payload)
{
    TemporaryChange current_command_payload_change { m_current_command_payload, payload };
    switch (command_type) {
#define PLAY_DISPLAY_LIST_COMMAND(command_type)                                                  \
    case DisplayListCommandType::command_type:                                                   \
        play_command(read_display_list_object<command_type>({ command, sizeof(command_type) })); \
        break;
        ENUMERATE_DISPLAY_LIST_COMMANDS_PLAYED_AS_RECORDED(PLAY_DISPLAY_LIST_COMMAND)
#undef PLAY_DISPLAY_LIST_COMMAND
    default:
        // NB: The replay resolves every other command of a display list itself, and validation rejects a command of
        //     the canvas 2D stream in one.
        VERIFY_NOT_REACHED();
    }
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

static void clip_to_rounded_rect(SkCanvas& canvas, auto const& rect, Gfx::CornerRadii const& corner_radii, SkClipOp clip_op)
{
    if (corner_radii.has_any_radius())
        canvas.clipRRect(to_skia_rrect(rect, corner_radii), clip_op, true);
    else
        canvas.clipRect(to_skia_rect(rect), clip_op, true);
}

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

static Gfx::FloatMatrix4x4 to_gfx_matrix4x4(SkM44 const& matrix)
{
    Gfx::FloatMatrix4x4 result;
    for (int row = 0; row < 4; ++row) {
        for (int column = 0; column < 4; ++column)
            result[row, column] = matrix.rc(row, column);
    }
    return result;
}

void DisplayListPlayerSkia::flush(Gfx::PaintingSurface& surface)
{
    if (auto context = surface.skia_backend_context())
        context->flush_and_submit(surface);
    surface.flush();
}

void DisplayListPlayerSkia::flush_async(Gfx::PaintingSurface& surface, Function<void()>&& callback)
{
    if (auto context = surface.skia_backend_context())
        context->flush_and_submit_async(surface, move(callback));
    else
        callback();
    surface.flush();
}

static bool rect_is_pixel_aligned(SkRect const& rect)
{
    return rect.left() == roundf(rect.left()) && rect.top() == roundf(rect.top()) && rect.right() == roundf(rect.right()) && rect.bottom() == roundf(rect.bottom());
}

void DisplayListPlayerSkia::paint_scrollbar(PresentedScrollbar const& scrollbar)
{
    auto opacity = scrollbar.opacity;
    if (opacity <= 0)
        return;

    auto gutter_rect = to_skia_rect(scrollbar.gutter_rect);

    auto thumb_rect = to_skia_rect(scrollbar.thumb_rect);
    auto radius = thumb_rect.width() / 2;
    auto thumb_rrect = SkRRect::MakeRectXY(thumb_rect, radius, radius);

    auto& canvas = surface().canvas();

    SkPaint gutter_fill_paint;
    gutter_fill_paint.setColor(to_skia_color(scrollbar.track_color));
    gutter_fill_paint.setAlphaf(gutter_fill_paint.getAlphaf() * opacity);
    gutter_fill_paint.setAntiAlias(!rect_is_pixel_aligned(gutter_rect));
    if (gutter_fill_paint.getAlphaf() > 0)
        canvas.drawRect(gutter_rect, gutter_fill_paint);

    if (thumb_rect.isEmpty())
        return;

    SkPaint thumb_fill_paint;
    thumb_fill_paint.setColor(to_skia_color(scrollbar.thumb_color));
    thumb_fill_paint.setAlphaf(thumb_fill_paint.getAlphaf() * opacity);
    // A thumb that is growing or shrinking has edges between pixels.
    thumb_fill_paint.setAntiAlias(!rect_is_pixel_aligned(thumb_rect));
    canvas.drawRRect(thumb_rrect, thumb_fill_paint);

    SkPaint stroke_paint;
    stroke_paint.setStroke(true);
    stroke_paint.setStrokeWidth(1);
    stroke_paint.setAntiAlias(true);
    stroke_paint.setColor(to_skia_color(scrollbar.thumb_outline_color));
    stroke_paint.setAlphaf(stroke_paint.getAlphaf() * opacity);
    canvas.drawRRect(thumb_rrect, stroke_paint);
}

// The turn that sets a run laid out as horizontal text, from the top-left corner of rect, along a vertical line.
static SkMatrix vertical_glyph_run_rotation(Gfx::IntRect const& rect, Gfx::GlyphRunOrientation orientation)
{
    if (orientation == Gfx::GlyphRunOrientation::VerticalCounterclockwise) {
        // A quarter turn counterclockwise about the top-left corner, then down by the rect's height: The run starts at
        // the bottom-left corner and runs upwards, with the tops of its glyphs facing left.
        auto rotation = SkMatrix::Translate(0, rect.height());
        rotation.preRotate(-90, rect.top_left().x(), rect.top_left().y());
        return rotation;
    }
    auto rotation = SkMatrix::Translate(rect.width(), 0);
    rotation.preRotate(90, rect.top_left().x(), rect.top_left().y());
    return rotation;
}

static void draw_glyph_run(SkCanvas& canvas, SkTextBlob const& blob, Gfx::IntRect const& rect, Gfx::FloatPoint translation, Gfx::GlyphRunOrientation orientation, SkPaint const& paint)
{
    if (orientation == Gfx::GlyphRunOrientation::Horizontal) {
        canvas.drawTextBlob(&blob, translation.x(), translation.y(), paint);
        return;
    }
    canvas.save();
    canvas.concat(vertical_glyph_run_rotation(rect, orientation));
    canvas.drawTextBlob(&blob, translation.x(), translation.y(), paint);
    canvas.restore();
}

static SkRect glyph_run_bounds_including_antialiasing(SkTextBlob const& blob, Gfx::IntRect const& rect, Gfx::FloatPoint translation, Gfx::GlyphRunOrientation orientation)
{
    auto bounds = blob.bounds().makeOffset(translation.x(), translation.y());
    if (orientation != Gfx::GlyphRunOrientation::Horizontal)
        bounds = vertical_glyph_run_rotation(rect, orientation).mapRect(bounds);
    bounds.outset(1, 1);
    return bounds;
}

void DisplayListPlayerSkia::play_command(DrawGlyphRun const& command)
{
    auto glyphs = inline_objects<DisplayListGlyph>(command.glyphs);
    if (glyphs.is_empty())
        return;

    auto& canvas = surface().canvas();
    auto const& opaque_background = m_raster_state->opaque_text_background;
    bool uses_lcd_text = !opaque_background.isEmpty()
        && m_surfaces.size() == 1
        && command.stroke_width == 0
        && command.orientation == Gfx::GlyphRunOrientation::Horizontal
        && canvas.getTopProps().pixelGeometry() != kUnknown_SkPixelGeometry
        && canvas.getLocalToDeviceAs3x3().isTranslate();
    if (uses_lcd_text) {
        auto bounds = to_skia_rect(command.glyph_bounding_rect);
        bounds.outset(2, 2);
        uses_lcd_text = opaque_background.contains(canvas.getLocalToDeviceAs3x3().mapRect(bounds));
    }
    auto blob = raster_cache().text_blob(font(command.font_id), command.font_id, command.scale, glyphs, command.font_smoothing, uses_lcd_text);
    if (!blob)
        return;

    SkPaint paint;
    paint.setColor(to_skia_color(command.color));
    if (command.stroke_width > 0) {
        paint.setStyle(SkPaint::kStroke_Style);
        paint.setStrokeWidth(command.stroke_width);
        paint.setStrokeMiter(4);
        paint.setAntiAlias(true);
    }
    draw_glyph_run(canvas, *blob, command.rect, command.translation, command.orientation, paint);
}

static void apply_compositing_and_blending_operator(SkPaint& paint, Gfx::CompositingAndBlendingOperator compositing_and_blending_operator)
{
    if (compositing_and_blending_operator != Gfx::CompositingAndBlendingOperator::Normal)
        paint.setBlender(Gfx::to_skia_blender(compositing_and_blending_operator));
}

void DisplayListPlayerSkia::fill_rect(RustFFI::ResolvedFillRect const& fill)
{
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setColor(to_skia_color(fill.color));
    apply_compositing_and_blending_operator(paint, fill.compositing_and_blending_operator);
    auto rect = to_skia_rect(fill.rect);
    canvas.drawRect(rect, paint);

    if (m_allows_lcd_text
        && fill.color.alpha() == 255
        && fill.compositing_and_blending_operator == Gfx::CompositingAndBlendingOperator::Normal
        && m_surfaces.size() == 1
        && canvas.getSaveCount() == m_raster_state->base_save_count
        && canvas.getTopProps().pixelGeometry() != kUnknown_SkPixelGeometry
        && canvas.getLocalToDeviceAs3x3().isTranslate()) {
        // This fill passed through only the compositor's damage clip, which also clips the text.
        // Store the fill's bounds independent of that clip so partial repaints use the same edging.
        auto opaque_bounds = SkRect::Make(canvas.getLocalToDeviceAs3x3().mapRect(rect).roundIn());
        auto& opaque_background = m_raster_state->opaque_text_background;
        if (opaque_background.isEmpty() || opaque_bounds.contains(opaque_background))
            opaque_background = opaque_bounds;
    }
}

void DisplayListPlayerSkia::play_command(PaintCaret const& command)
{
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setColor(to_skia_color(command.color));
    canvas.drawRect(to_skia_rect(command.rect), paint);
}

void DisplayListPlayerSkia::draw_composited_context(RustFFI::CompositedContextDraw const& command)
{
    auto image = static_cast<Gfx::PaintingSurface*>(command.surface)->sk_image_snapshot<sk_sp<SkImage>>();
    if (!image)
        return;

    auto dst_rect = to_skia_rect(command.dst_rect);
    auto src_rect = to_skia_rect(command.src_rect);
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    canvas.drawImageRect(image.get(), src_rect, dst_rect, to_skia_sampling_options(command.scaling_mode), &paint, SkCanvas::kStrict_SrcRectConstraint);
}

// Default sampling lands a tile's pixels unchanged where both rects have one size, as when the compositor copies them
// outside the replay.
void DisplayListPlayerSkia::draw_surface(RustFFI::SurfaceDraw const& draw)
{
    auto image = static_cast<Gfx::PaintingSurface*>(draw.surface)->sk_image_snapshot<sk_sp<SkImage>>();
    if (!image)
        return;
    SkPaint paint;
    paint.setBlendMode(SkBlendMode::kSrcOver);
    Gfx::draw_tile_image_rect(surface().canvas(), *image, to_skia_rect(draw.source_rect), to_skia_rect(draw.target_rect), draw.filtered, paint);
}

void DisplayListPlayerSkia::play_command(DrawCanvas const& command)
{
    auto const* surfaces = canvas_surfaces();
    if (!surfaces)
        return;

    auto* canvas_surface = surfaces->canvas_surface(command.canvas_id);
    if (!canvas_surface)
        return;

    sk_sp<SkImage> image;
    RefPtr<Gfx::Bitmap> read_back_bitmap;
    if (!m_skia_backend_context && canvas_surface->skia_backend_context()) {
        auto bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, canvas_surface->size());
        if (bitmap.is_error())
            return;
        read_back_bitmap = bitmap.release_value();
        canvas_surface->read_into_bitmap(*read_back_bitmap);
        image = Gfx::sk_image_from_bitmap(*read_back_bitmap, {});
    } else {
        image = canvas_surface->sk_image_snapshot<sk_sp<SkImage>>();
    }
    if (!image)
        return;

    auto dst_rect = to_skia_rect(command.dst_rect);
    SkRect src_rect = SkRect::MakeIWH(image->width(), image->height());
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    canvas.drawImageRect(image.get(), src_rect, dst_rect, to_skia_sampling_options(command.scaling_mode), &paint, SkCanvas::kStrict_SrcRectConstraint);
}

void DisplayListPlayerSkia::play_command(DrawVideoFrame const& command)
{
    if (!m_current_video_frame)
        return;
    auto frame = m_current_video_frame(command.video_sink_handle);
    if (!frame)
        return;

    Gfx::IntSize visible_size;
    auto image = raster_cache().image_for_video_sink(command.video_sink_handle, *frame, m_skia_backend_context, visible_size);
    if (!image)
        return;

    auto dst_rect = to_skia_rect(command.dst_rect);
    SkRect src_rect = SkRect::MakeIWH(min(visible_size.width(), image->width()), min(visible_size.height(), image->height()));
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    canvas.drawImageRect(image.get(), src_rect, dst_rect, to_skia_sampling_options(command.scaling_mode), &paint, SkCanvas::kStrict_SrcRectConstraint);
}

// Images invert lightness in Oklab, same as solid colors. Skia's high-contrast filter inverts through HSL, which sends
// white to black where a fill of that same white lands on the dark surface color. A page with both would show the seam.
sk_sp<SkColorFilter> force_dark_image_color_filter()
{
    // Compiled once and deliberately leaked: it lives as long as the process, and a static with a destructor here would
    // be an exit-time destructor. The filter takes no uniforms, so one instance serves every draw.
    static auto* filter = [] {
        auto result = SkRuntimeEffect::MakeForColorFilter(SkString(R"(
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
        return result.effect->makeColorFilter(nullptr).release();
    }();

    return sk_ref_sp(filter);
}

void DisplayListPlayerSkia::play_command(DrawScaledDecodedImageFrame const& command)
{
    auto const& registered_frame = image_frame(command.frame_id);
    auto const& frame = registered_frame.frame();
    auto image = raster_cache().image_for_image_frame(frame, command.frame_id, m_skia_backend_context);
    if (!image)
        return;

    auto dst_rect = to_skia_rect(command.dst_rect);
    auto& canvas = surface().canvas();
    auto sampling = to_skia_sampling_options(command.scaling_mode);
    auto should_force_dark = command.apply_force_dark && registered_frame.should_force_dark();
    auto src_rect = command.src_rect.value_or(Gfx::FloatRect { 0, 0, static_cast<float>(image->width()), static_cast<float>(image->height()) });
    auto gain_map_shader = [&]() -> sk_sp<SkShader> {
        if (m_gain_map_headroom <= 1.f || should_force_dark || surface().pixel_range() != Gfx::PixelRange::Extended)
            return nullptr;
        auto const* gain_map = frame.gain_map();
        if (!gain_map || gain_map->metadata.base_hdr_headroom >= gain_map->metadata.alternate_hdr_headroom
            || m_gain_map_headroom <= AK::exp2(gain_map->metadata.base_hdr_headroom))
            return nullptr;
        auto gain_map_image = raster_cache().image_for_image_frame(frame, command.frame_id, m_skia_backend_context, DisplayListRasterCache::ImageRendition::GainMap);
        if (!gain_map_image)
            return nullptr;

        auto gain_map_rect = src_rect.scaled(static_cast<float>(gain_map_image->width()) / image->width(), static_cast<float>(gain_map_image->height()) / image->height());
        return SkGainmapShader::Make(image, to_skia_rect(src_rect), sampling, gain_map_image, to_skia_rect(gain_map_rect),
            SkSamplingOptions(SkFilterMode::kLinear), Gfx::to_skia_gain_map_info(gain_map->metadata), dst_rect,
            m_gain_map_headroom, surface().sk_surface().imageInfo().refColorSpace());
    }();

    SkPaint paint;
    paint.setAntiAlias(true);
    if (command.isolated_backdrop_color.has_value()) {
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
            image_shader = image_shader->makeWithColorFilter(force_dark_image_color_filter());
        auto backdrop_shader = SkShaders::Color(to_skia_color(command.isolated_backdrop_color.value()));
        paint.setShader(SkShaders::Blend(Gfx::to_skia_blender(command.compositing_and_blending_operator), move(backdrop_shader), move(image_shader)));
        canvas.drawRect(dst_rect, paint);
        return;
    }

    if (should_force_dark)
        paint.setColorFilter(force_dark_image_color_filter());
    if (command.compositing_and_blending_operator != Gfx::CompositingAndBlendingOperator::Normal)
        paint.setBlender(Gfx::to_skia_blender(command.compositing_and_blending_operator));
    if (gain_map_shader) {
        paint.setShader(move(gain_map_shader));
        canvas.drawRect(dst_rect, paint);
    } else if (command.src_rect.has_value()) {
        canvas.drawImageRect(image.get(), to_skia_rect(src_rect), dst_rect, sampling, &paint, SkCanvas::kStrict_SrcRectConstraint);
    } else {
        canvas.drawImageRect(image.get(), dst_rect, sampling, &paint);
    }
}

void DisplayListPlayerSkia::play_command(DrawRepeatedDecodedImageFrame const& command)
{
    auto const& frame = image_frame(command.frame_id).frame();
    auto image = raster_cache().image_for_image_frame(image_frame(command.frame_id).frame(), command.frame_id, m_skia_backend_context);
    if (!image)
        return;

    SkMatrix matrix;
    auto dst_rect = command.dst_rect.to_type<float>();
    auto src_size = frame.size().to_type<float>();
    matrix.setScale(dst_rect.width() / src_size.width(), dst_rect.height() / src_size.height());
    matrix.postTranslate(dst_rect.x(), dst_rect.y());
    auto sampling_options = to_skia_sampling_options(command.scaling_mode);

    auto tile_mode_x = command.repeat.x ? SkTileMode::kRepeat : SkTileMode::kDecal;
    auto tile_mode_y = command.repeat.y ? SkTileMode::kRepeat : SkTileMode::kDecal;
    auto shader = image->makeShader(tile_mode_x, tile_mode_y, sampling_options, matrix);

    SkPaint paint;
    paint.setAntiAlias(true);
    auto should_force_dark = command.apply_force_dark && image_frame(command.frame_id).should_force_dark();
    if (command.isolated_backdrop_color.has_value()) {
        // The backdrop arrives already resolved by the recorder, so only the image gets the filter; filtering the
        // blended result would run the backdrop through the image transform on top of its own.
        if (should_force_dark)
            shader = shader->makeWithColorFilter(force_dark_image_color_filter());
        auto backdrop_shader = SkShaders::Color(to_skia_color(command.isolated_backdrop_color.value()));
        paint.setShader(SkShaders::Blend(Gfx::to_skia_blender(command.compositing_and_blending_operator), move(backdrop_shader), move(shader)));
    } else {
        if (should_force_dark)
            paint.setColorFilter(force_dark_image_color_filter());
        paint.setShader(shader);
    }
    if (!command.isolated_backdrop_color.has_value() && command.compositing_and_blending_operator != Gfx::CompositingAndBlendingOperator::Normal)
        paint.setBlender(Gfx::to_skia_blender(command.compositing_and_blending_operator));
    auto& canvas = surface().canvas();
    canvas.drawPaint(paint);
}

static void paint_repeated_image(SkCanvas& canvas, SkImage& image, Gfx::FloatRect const& dst_rect, Gfx::FloatSize const& tile_step, Gfx::ScalingMode scaling_mode, Gfx::CompositingAndBlendingOperator compositing_and_blending_operator, bool repeat_x, bool repeat_y)
{
    auto scale_x = dst_rect.width() / image.width();
    auto scale_y = dst_rect.height() / image.height();
    SkMatrix matrix;
    matrix.setTranslate(dst_rect.x(), dst_rect.y());
    matrix.preScale(scale_x, scale_y);

    auto tile_mode_x = repeat_x ? SkTileMode::kRepeat : SkTileMode::kDecal;
    auto tile_mode_y = repeat_y ? SkTileMode::kRepeat : SkTileMode::kDecal;
    auto sampling_options = to_skia_sampling_options(scaling_mode);
    sk_sp<SkShader> shader;
    if (tile_step == dst_rect.size()) {
        shader = image.makeShader(tile_mode_x, tile_mode_y, sampling_options, &matrix);
    } else {
        // The transparent part of the picture is the gap between tiles. Keep its bounds fractional:
        // rounding the period to the raster size would accumulate an error across the background.
        SkPictureRecorder tile_recorder;
        auto tile_bounds = SkRect::MakeWH(tile_step.width() / scale_x, tile_step.height() / scale_y);
        auto* tile_canvas = tile_recorder.beginRecording(tile_bounds);
        tile_canvas->drawImage(&image, 0, 0, sampling_options);
        auto tile_picture = tile_recorder.finishRecordingAsPicture();
        shader = tile_picture->makeShader(tile_mode_x, tile_mode_y, sampling_options.filter, &matrix, &tile_bounds);
    }
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setShader(shader);
    apply_compositing_and_blending_operator(paint, compositing_and_blending_operator);
    canvas.drawPaint(paint);
}

void DisplayListPlayerSkia::play_command(DrawTiledDecodedImageFrame const& command)
{
    auto image = raster_cache().image_for_image_frame(image_frame(command.frame_id).frame(), command.frame_id, m_skia_backend_context);
    if (!image)
        return;

    auto sampling_options = to_skia_sampling_options(command.scaling_mode);

    auto scale_x = command.tile_rect.width() / command.src_rect.width();
    auto scale_y = command.tile_rect.height() / command.src_rect.height();
    auto tile_step_width = command.tile_step.width();
    auto tile_step_height = command.tile_step.height();

    SkPictureRecorder tile_recorder;
    auto tile_bounds = SkRect::MakeWH(tile_step_width / scale_x, tile_step_height / scale_y);
    auto* tile_canvas = tile_recorder.beginRecording(tile_bounds);
    SkPaint tile_paint;
    tile_paint.setAntiAlias(true);
    if (command.apply_force_dark && image_frame(command.frame_id).should_force_dark())
        tile_paint.setColorFilter(force_dark_image_color_filter());
    tile_canvas->drawImageRect(
        image.get(),
        to_skia_rect(command.src_rect),
        SkRect::MakeWH(command.src_rect.width(), command.src_rect.height()),
        sampling_options,
        &tile_paint,
        SkCanvas::kStrict_SrcRectConstraint);
    auto tile_picture = tile_recorder.finishRecordingAsPicture();

    SkMatrix matrix;
    matrix.setTranslate(command.tile_rect.x(), command.tile_rect.y());
    matrix.preScale(scale_x, scale_y);

    auto is_single_tile_axis = [](Optional<u32> const& tile_count) {
        return tile_count.has_value() && tile_count.value() == 1;
    };
    auto tile_mode_x = is_single_tile_axis(command.tile_count_x) ? SkTileMode::kDecal : SkTileMode::kRepeat;
    auto tile_mode_y = is_single_tile_axis(command.tile_count_y) ? SkTileMode::kDecal : SkTileMode::kRepeat;
    auto filter_mode = [&] {
        switch (command.scaling_mode) {
        case Gfx::ScalingMode::None:
        case Gfx::ScalingMode::NearestNeighbor:
            return SkFilterMode::kNearest;
        case Gfx::ScalingMode::Bilinear:
        case Gfx::ScalingMode::BilinearMipmap:
            return SkFilterMode::kLinear;
        }
        VERIFY_NOT_REACHED();
    }();

    auto shader = tile_picture->makeShader(tile_mode_x, tile_mode_y, filter_mode, &matrix, &tile_bounds);

    auto pattern_left = command.tile_count_x.has_value() ? command.tile_rect.left() : static_cast<float>(command.clip_rect.left());
    auto pattern_top = command.tile_count_y.has_value() ? command.tile_rect.top() : static_cast<float>(command.clip_rect.top());
    auto pattern_right = command.tile_count_x.has_value()
        ? command.tile_rect.left() + (command.tile_count_x.value() - 1) * command.tile_step.width() + command.tile_rect.width()
        : static_cast<float>(command.clip_rect.right());
    auto pattern_bottom = command.tile_count_y.has_value()
        ? command.tile_rect.top() + (command.tile_count_y.value() - 1) * command.tile_step.height() + command.tile_rect.height()
        : static_cast<float>(command.clip_rect.bottom());
    Gfx::FloatRect pattern_rect { pattern_left, pattern_top, pattern_right - pattern_left, pattern_bottom - pattern_top };
    pattern_rect.intersect(command.clip_rect.to_type<float>());
    if (pattern_rect.is_empty())
        return;

    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setShader(shader);

    auto& canvas = surface().canvas();
    canvas.drawRect(to_skia_rect(pattern_rect), paint);
}

void DisplayListPlayerSkia::play_command(DrawRepeatedTile const& command)
{
    auto image = exchange(m_raster_state->tile_raster_for_next_command, nullptr);
    if (!image)
        return;
    paint_repeated_image(surface().canvas(), *image, command.dst_rect, command.tile_step, command.scaling_mode, command.compositing_and_blending_operator, command.repeat.x, command.repeat.y);
}

static Gfx::IntSize raster_size_of(RustFFI::TileRaster const& tile)
{
    return tile.size.scaled(max(tile.raster_scale, 1));
}

bool DisplayListPlayerSkia::begin_tile_raster(RustFFI::TileRaster const& tile)
{
    m_raster_state->tile_raster_for_next_command = nullptr;
    auto raster_size = raster_size_of(tile);
    if (tile.cacheable) {
        if (auto image = raster_cache().repeated_tile_raster(tile.key, raster_size, m_skia_backend_context)) {
            m_raster_state->tile_raster_for_next_command = move(image);
            return false;
        }
    }
    // NB: A tile can be larger than any surface, e.g. a background tile far wider than a bitmap can be.
    auto tile_surface_or_error = Gfx::PaintingSurface::try_create_with_size(raster_size, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, m_skia_backend_context);
    if (tile_surface_or_error.is_error())
        return false;
    auto tile_surface = tile_surface_or_error.release_value();
    tile_surface->canvas().clear(SK_ColorTRANSPARENT);
    tile_surface->canvas().scale(max(tile.raster_scale, 1), max(tile.raster_scale, 1));
    m_raster_state->tile_rasters_in_progress.append({ tile, tile_surface });
    m_surfaces.append(tile_surface);
    return true;
}

void DisplayListPlayerSkia::end_tile_raster()
{
    auto raster = m_raster_state->tile_rasters_in_progress.take_last();
    VERIFY(m_surfaces.last().ptr() == raster.surface.ptr());
    (void)m_surfaces.take_last();
    raster.surface->canvas().resetMatrix();
    auto image = raster.surface->sk_surface().makeImageSnapshot();
    if (image && raster.tile.cacheable)
        raster_cache().add_repeated_tile_raster(raster.tile.key, raster_size_of(raster.tile), m_skia_backend_context, image);
    m_raster_state->tile_raster_for_next_command = move(image);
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

ReadonlySpan<Color> DisplayListPlayerSkia::gradient_colors(DisplayListGradientColorStops color_stops) const
{
    return inline_objects<Color>(color_stops.colors);
}

ReadonlySpan<float> DisplayListPlayerSkia::gradient_positions(DisplayListGradientColorStops color_stops) const
{
    return inline_objects<float>(color_stops.positions);
}

static Vector<SkColor4f> to_skia_gradient_colors(ReadonlySpan<Color> color_stop_colors)
{
    Vector<SkColor4f> colors;
    colors.ensure_capacity(color_stop_colors.size());
    for (auto color : color_stop_colors)
        colors.unchecked_append(to_skia_color4f(color));
    return colors;
}

void DisplayListPlayerSkia::play_command(PaintLinearGradient const& command)
{
    auto color_stop_colors = gradient_colors(command.color_stops);
    auto color_stop_positions = gradient_positions(command.color_stops);
    VERIFY(!color_stop_colors.is_empty());

    auto colors = to_skia_gradient_colors(color_stop_colors);

    auto rect = command.gradient_rect.to_type<float>();
    auto length = calculate_gradient_length<float>(rect.size(), command.gradient_angle);

    // Starting and ending points before rotation (0deg / "to top")
    auto rect_center = rect.center();
    auto start = rect_center.translated(0, (.5f - command.first_stop_position) * length);
    auto end = start.translated(0, command.repeat_length * -length);
    Array const points { to_skia_point(start), to_skia_point(end) };

    SkMatrix matrix;
    matrix.setRotate(command.gradient_angle, rect_center.x(), rect_center.y());

    // NB: A gradient that does not repeat extends its first and last colors past its gradient line. Repeating it
    //     instead puts its first color where the edges of the box sample just past the end of the line.
    auto tile_mode = command.color_stops.repeating ? SkTileMode::kRepeat : SkTileMode::kClamp;
    auto color_space = SkColorSpace::MakeSRGB();
    auto interpolation = to_skia_interpolation(command.interpolation_method);
    SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { color_stop_positions.data(), color_stop_positions.size() }, tile_mode, color_space }, interpolation };
    auto shader = SkShaders::LinearGradient(points.data(), gradient, &matrix);

    SkPaint paint;
    paint.setDither(true);
    paint.setShader(shader);
    apply_compositing_and_blending_operator(paint, command.compositing_and_blending_operator);
    surface().canvas().drawRect(to_skia_rect(rect), paint);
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

void DisplayListPlayerSkia::play_command(PaintOuterBoxShadow const& command)
{
    auto content_rrect = to_skia_rrect(command.device_content_rect, command.content_corner_radii);

    auto& canvas = surface().canvas();
    canvas.save();
    canvas.clipRRect(content_rrect, SkClipOp::kDifference, true);
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setColor(to_skia_color(command.color));
    auto shadow_rounded_rect = to_skia_rrect(command.shadow_rect, command.shadow_corner_radii);
    paint.setMaskFilter(blur_mask_filter(canvas, command.blur_radius / 2, shadow_rounded_rect.rect().center()));
    canvas.drawRRect(shadow_rounded_rect, paint);
    canvas.restore();
}

// An outer shadow is drawn outside the box's shape and an inner one inside it, blurred as the rounded rectangle box
// shadows are.
void DisplayListPlayerSkia::play_command(PaintPathBoxShadow const& command)
{
    auto shape = path_from_data(command.shape_path_data);

    // The spread distance grows the shape of an outer shadow, and shrinks the shape whose outside casts an inner one,
    // by the outline of a stroke along the shape twice as wide.
    auto shadow_shape = shape;
    if (command.spread_shadow_shape_path_data.size != 0) {
        shadow_shape = path_from_data(command.spread_shadow_shape_path_data);
    } else if (command.spread_distance != 0) {
        SkPaint outline_paint;
        outline_paint.setStyle(SkPaint::kStroke_Style);
        outline_paint.setStrokeWidth(2 * AK::abs(command.spread_distance));
        outline_paint.setStrokeJoin(SkPaint::kMiter_Join);
        auto outline = skpathutils::FillPathWithPaint(shape, outline_paint);
        bool grows = command.inner ? command.spread_distance < 0 : command.spread_distance > 0;
        if (auto result = Op(shape, outline, grows ? SkPathOp::kUnion_SkPathOp : SkPathOp::kDifference_SkPathOp); result.has_value())
            shadow_shape = *result;
    }
    shadow_shape = shadow_shape.makeOffset(command.offset.x(), command.offset.y());

    if (command.inner) {
        // Everything outside the shape casts the inner shadow, so it is a rectangle reaching past the blur with the
        // shape cut out of it.
        auto margin = AK::abs(command.spread_distance) + AK::abs(command.offset.x()) + AK::abs(command.offset.y()) + command.blur_radius * 2 + 1;
        auto outside = SkPath::Rect(shape.getBounds().makeOutset(margin, margin));
        if (auto result = Op(outside, shadow_shape, SkPathOp::kDifference_SkPathOp); result.has_value())
            shadow_shape = *result;
    }

    auto& canvas = surface().canvas();
    canvas.save();
    canvas.clipPath(shape, command.inner ? SkClipOp::kIntersect : SkClipOp::kDifference, true);
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setColor(to_skia_color(command.color));
    if (command.blur_radius > 0)
        paint.setMaskFilter(blur_mask_filter(canvas, command.blur_radius / 2, shape.getBounds().center()));
    canvas.drawPath(shadow_shape, paint);
    canvas.restore();
}

void DisplayListPlayerSkia::play_command(PaintInnerBoxShadow const& command)
{
    auto outer_rect = to_skia_rrect(command.outer_shadow_rect, command.content_corner_radii);
    auto inner_rect = to_skia_rrect(command.inner_shadow_rect, command.inner_shadow_corner_radii);

    auto outer_path = SkPath::RRect(outer_rect);
    auto inner_path = SkPath::RRect(inner_rect);

    auto result = Op(outer_path, inner_path, SkPathOp::kDifference_SkPathOp);
    if (!result.has_value()) {
        VERIFY_NOT_REACHED();
    }
    auto result_path = *std::move(result);

    auto& canvas = surface().canvas();
    SkPaint path_paint;
    path_paint.setAntiAlias(true);
    path_paint.setColor(to_skia_color(command.color));
    path_paint.setMaskFilter(blur_mask_filter(canvas, command.blur_radius / 2, outer_rect.rect().center()));
    canvas.save();
    canvas.clipRRect(to_skia_rrect(command.device_content_rect, command.content_corner_radii), true);
    canvas.drawPath(result_path, path_paint);
    canvas.restore();
}

// Skia rasterizes glyph coverage differently depending on the paint color, so a shadow can reuse another shadow's
// glyph raster only when both draw the glyphs in the same color. Moving that raster by whole pixels then lands
// exactly where drawing the glyphs at the shadow's own offset would.
static bool draws_same_glyph_raster_shifted_by_whole_pixels(TextShadowLayer const& anchor, TextShadowLayer const& layer)
{
    return layer.color.with_alpha(255) == anchor.color.with_alpha(255)
        && layer.offset - anchor.offset == (layer.rounded_offset - anchor.rounded_offset).to_type<float>();
}

void DisplayListPlayerSkia::play_command(PaintTextShadow const& command)
{
    auto glyphs = inline_objects<DisplayListGlyph>(command.glyphs);
    auto layers = inline_objects<TextShadowLayer>(command.layers);
    if (glyphs.is_empty() || layers.is_empty())
        return;

    auto blob = raster_cache().text_blob(font(command.font_id), command.font_id, command.scale, glyphs, command.font_smoothing);
    if (!blob)
        return;

    // Each saveLayer costs Skia a render pass, so consecutive shadows share one layer whenever they can be drawn as
    // whole-pixel copies of a single glyph raster. A device transform beyond a translation would turn those
    // whole-pixel shifts into resampling, so then every shadow keeps a layer of its own.
    auto& canvas = surface().canvas();
    bool const shadows_can_share_glyph_raster = canvas.getTotalMatrix().isTranslate();
    size_t group_start = 0;
    while (group_start < layers.size()) {
        auto const& anchor = layers[group_start];
        size_t group_end = group_start + 1;
        while (shadows_can_share_glyph_raster && group_end < layers.size() && draws_same_glyph_raster_shifted_by_whole_pixels(anchor, layers[group_end]))
            ++group_end;

        // DropShadowOnly tints the layer with a kSrcIn blend, so color glyphs, which Skia paints with their own colors,
        // become a flat silhouette in the shadow color. The glyphs are drawn opaquely below so each shadow color's
        // alpha is applied exactly once.
        Vector<sk_sp<SkImageFilter>, 8> shadow_filters;
        for (auto const& layer : layers.slice(group_start, group_end - group_start)) {
            auto shift_from_anchor = layer.rounded_offset - anchor.rounded_offset;
            SkScalar blur_sigma = layer.blur_radius / 2;
            shadow_filters.append(SkImageFilters::DropShadowOnly(shift_from_anchor.x(), shift_from_anchor.y(), blur_sigma, blur_sigma, to_skia_color(layer.color), nullptr));
        }
        SkPaint shadow_paint;
        shadow_paint.setImageFilter(shadow_filters.size() == 1
                ? shadow_filters.first()
                : SkImageFilters::Merge(shadow_filters.data(), static_cast<int>(shadow_filters.size())));
        // Without bounds the layer would span the whole clip. Skia maps these glyph bounds through the shadow filters
        // to find where the shadows land.
        auto glyph_rect = command.rect.translated(anchor.rounded_offset);
        auto glyph_translation = command.translation + anchor.offset;
        auto glyph_bounds = glyph_run_bounds_including_antialiasing(*blob, glyph_rect, glyph_translation, command.orientation);
        canvas.saveLayer(SkCanvas::SaveLayerRec(&glyph_bounds, &shadow_paint, nullptr, 0));
        SkPaint glyph_paint;
        glyph_paint.setColor(to_skia_color(anchor.color.with_alpha(255)));
        draw_glyph_run(canvas, *blob, glyph_rect, glyph_translation, command.orientation, glyph_paint);
        canvas.restore();

        group_start = group_end;
    }
}

void DisplayListPlayerSkia::fill_rect_with_rounded_corners(RustFFI::ResolvedFillRectWithRoundedCorners const& fill)
{
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setColor(to_skia_color(fill.color));
    paint.setAntiAlias(true);

    auto rounded_rect = to_skia_rrect(fill.rect, fill.corner_radii);
    canvas.drawRRect(rounded_rect, paint);
}

void DisplayListPlayerSkia::play_command(FillRoundedRectRing const& command)
{
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setColor(to_skia_color(command.color));
    paint.setAntiAlias(true);

    auto const& rect = command.rect;
    int top_width = clamp(command.top_width, 0, rect.height());
    int bottom_width = clamp(command.bottom_width, 0, rect.height() - top_width);
    int left_width = clamp(command.left_width, 0, rect.width());
    int right_width = clamp(command.right_width, 0, rect.width() - left_width);
    Gfx::IntRect inner_rect {
        rect.x() + left_width,
        rect.y() + top_width,
        rect.width() - left_width - right_width,
        rect.height() - top_width - bottom_width,
    };

    auto outer_rounded_rect = to_skia_rrect(rect, command.corner_radii);
    // Without curved corners the ring is four bands, which Skia batches as plain rects. Their shared
    // edges only stay invisible while they land on whole device pixels, so any other canvas transform
    // takes the single-draw route below, which resolves coverage once for the whole ring.
    auto const& canvas_matrix = canvas.getTotalMatrix();
    bool bands_stay_on_whole_pixels = canvas_matrix.isTranslate()
        && SkScalarIsInt(canvas_matrix.getTranslateX())
        && SkScalarIsInt(canvas_matrix.getTranslateY());
    if (outer_rounded_rect.isRect() && bands_stay_on_whole_pixels) {
        if (top_width > 0)
            canvas.drawRect(to_skia_rect(Gfx::IntRect { rect.x(), rect.y(), rect.width(), top_width }), paint);
        if (bottom_width > 0)
            canvas.drawRect(to_skia_rect(Gfx::IntRect { rect.x(), inner_rect.y() + inner_rect.height(), rect.width(), bottom_width }), paint);
        if (left_width > 0 && inner_rect.height() > 0)
            canvas.drawRect(to_skia_rect(Gfx::IntRect { rect.x(), inner_rect.y(), left_width, inner_rect.height() }), paint);
        if (right_width > 0 && inner_rect.height() > 0)
            canvas.drawRect(to_skia_rect(Gfx::IntRect { inner_rect.x() + inner_rect.width(), inner_rect.y(), right_width, inner_rect.height() }), paint);
        return;
    }

    if (inner_rect.is_empty()) {
        canvas.drawRRect(outer_rounded_rect, paint);
        return;
    }

    // An inner corner keeps its curve only while both radii stay positive after the adjacent edges
    // are taken off, which is how SkRRect treats a corner with one zero radius as well.
    auto inner_corner = [](Gfx::CornerRadius const& outer_corner, int horizontal_edge_width, int vertical_edge_width) {
        return Gfx::CornerRadius {
            max(outer_corner.horizontal_radius - horizontal_edge_width, 0),
            max(outer_corner.vertical_radius - vertical_edge_width, 0),
        };
    };
    Gfx::CornerRadii inner_corner_radii {
        inner_corner(command.corner_radii.top_left, left_width, top_width),
        inner_corner(command.corner_radii.top_right, right_width, top_width),
        inner_corner(command.corner_radii.bottom_right, right_width, bottom_width),
        inner_corner(command.corner_radii.bottom_left, left_width, bottom_width),
    };
    if (top_width > 0 && right_width > 0 && bottom_width > 0 && left_width > 0) {
        canvas.drawDRRect(outer_rounded_rect, to_skia_rrect(inner_rect, inner_corner_radii), paint);
        return;
    }

    // Skia's GPU drawDRRect leaves ghost edges where the outlines coincide. A single path cancels those edges.
    auto path = SkPathBuilder(SkPathFillType::kEvenOdd)
                    .addRRect(outer_rounded_rect)
                    .addRRect(to_skia_rrect(inner_rect, inner_corner_radii))
                    .setIsVolatile(true)
                    .detach();

    canvas.drawPath(path, paint);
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

template<typename MakeShader>
static SkPaint gradient_paint_style_to_skia_paint(
    DisplayListGradientPaintStyle const& paint_style,
    ReadonlySpan<Color> color_stop_colors,
    ReadonlySpan<float> color_stop_positions,
    Gfx::FloatRect const& bounding_rect,
    MakeShader make_shader)
{
    SkPaint paint;

    VERIFY(color_stop_colors.size() == color_stop_positions.size());

    auto colors = to_skia_gradient_colors(color_stop_colors);

    SkMatrix matrix;
    matrix.setTranslate(bounding_rect.x(), bounding_rect.y());
    if (paint_style.gradient_transform.has_value())
        matrix = matrix * to_skia_matrix(paint_style.gradient_transform.value());

    auto tile_mode = to_skia_tile_mode(paint_style.spread_method);

    paint.setShader(make_shader(colors, color_stop_positions, tile_mode, matrix));
    if (paint_style.color_space == Gfx::InterpolationColorSpace::LinearRGB) {
        paint.setColorFilter(SkColorFilters::LinearToSRGBGamma());
    }

    return paint;
}

SkPaint DisplayListPlayerSkia::paint_style_to_skia_paint(DisplayListPaintStyle const& paint_style, Gfx::FloatRect const& bounding_rect)
{
    auto make_gradient_paint = [&](auto make_shader) {
        return gradient_paint_style_to_skia_paint(
            paint_style.gradient,
            gradient_colors(paint_style.gradient.color_stops),
            gradient_positions(paint_style.gradient.color_stops),
            bounding_rect,
            make_shader);
    };

    switch (paint_style.paint_style_type) {
    case DisplayListPaintStyleType::None:
        return {};
    case DisplayListPaintStyleType::LinearGradient:
        return make_gradient_paint([&](Vector<SkColor4f> const& colors, ReadonlySpan<float> positions, SkTileMode tile_mode, SkMatrix const& matrix) {
            Array points {
                to_skia_point(paint_style.linear_gradient_start_point),
                to_skia_point(paint_style.linear_gradient_end_point),
            };
            SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { positions.data(), positions.size() }, tile_mode }, {} };
            return SkShaders::LinearGradient(points.data(), gradient, &matrix);
        });
    case DisplayListPaintStyleType::RadialGradient:
        return make_gradient_paint([&](Vector<SkColor4f> const& colors, ReadonlySpan<float> positions, SkTileMode tile_mode, SkMatrix const& matrix) {
            auto start_center = to_skia_point(paint_style.radial_gradient_start_center);
            auto end_center = to_skia_point(paint_style.radial_gradient_end_center);
            SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { positions.data(), positions.size() }, tile_mode }, {} };
            return SkShaders::TwoPointConicalGradient(start_center, paint_style.radial_gradient_start_radius, end_center, paint_style.radial_gradient_end_radius, gradient, &matrix);
        });
    case DisplayListPaintStyleType::Pattern: {
        auto const& tile_rect = paint_style.pattern_tile_rect;
        auto content_scale = paint_style.pattern_content_scale;
        auto tile_size = Gfx::IntSize(ceilf(tile_rect.width() * content_scale.width()), ceilf(tile_rect.height() * content_scale.height()));
        if (tile_size.is_empty())
            return {};

        // The replay rasterized the pattern's tile records just before this command.
        auto image = exchange(m_raster_state->tile_raster_for_next_command, nullptr);
        if (!image)
            return {};

        SkMatrix matrix;
        matrix.setTranslate(tile_rect.x(), tile_rect.y());

        matrix.preScale(tile_rect.width() / tile_size.width(), tile_rect.height() / tile_size.height());
        if (paint_style.pattern_transform.has_value())
            matrix.postConcat(to_skia_matrix(paint_style.pattern_transform.value()));

        auto sampling = SkSamplingOptions(SkFilterMode::kLinear);
        auto shader = image->makeShader(SkTileMode::kRepeat, SkTileMode::kRepeat, sampling, &matrix);

        SkPaint paint;
        paint.setShader(shader);
        return paint;
    }
    }
    VERIFY_NOT_REACHED();
}

SkPath DisplayListPlayerSkia::path_from_data(DisplayListDataSpan path_data) const
{
    return Gfx::skia_path_from_serialized_bytes(inline_data(path_data));
}

void DisplayListPlayerSkia::play_command(FillPath const& command)
{
    auto path = path_from_data(command.path_data);
    path.setFillType(to_skia_path_fill_type(command.winding_rule));

    SkPaint paint;
    if (command.paint_kind == PathPaintKind::PaintStyle) {
        paint = paint_style_to_skia_paint(command.paint_style, command.path_bounding_rect);
        paint.setAlphaf(command.opacity);
    } else {
        paint.setColor(to_skia_color(command.color));
    }
    paint.setAntiAlias(command.should_anti_alias == Gfx::ShouldAntiAlias::Yes);
    apply_compositing_and_blending_operator(paint, command.compositing_and_blending_operator);
    surface().canvas().drawPath(path, paint);
}

void DisplayListPlayerSkia::play_command(StrokePath const& command)
{
    auto path = path_from_data(command.path_data);
    SkPaint paint;
    if (command.paint_kind == PathPaintKind::PaintStyle) {
        paint = paint_style_to_skia_paint(command.paint_style, command.path_bounding_rect);
        paint.setAlphaf(command.opacity);
    } else {
        paint.setColor(to_skia_color(command.color));
    }
    paint.setAntiAlias(command.should_anti_alias == Gfx::ShouldAntiAlias::Yes);
    paint.setStyle(SkPaint::Style::kStroke_Style);
    paint.setStrokeWidth(command.thickness);
    paint.setStrokeCap(to_skia_cap(command.cap_style));
    paint.setStrokeJoin(to_skia_join(command.join_style));
    paint.setStrokeMiter(command.miter_limit);
    auto dash_array = inline_objects<float>(command.dash_array);
    paint.setPathEffect(SkDashPathEffect::Make({ dash_array.data(), dash_array.size() }, command.dash_offset));
    surface().canvas().drawPath(path, paint);
}

void DisplayListPlayerSkia::play_command(DrawEllipse const& command)
{
    auto const& rect = command.rect;
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setStyle(SkPaint::kStroke_Style);
    paint.setStrokeWidth(command.thickness);
    paint.setColor(to_skia_color(command.color));
    canvas.drawOval(to_skia_rect(rect), paint);
}

void DisplayListPlayerSkia::play_command(DrawLine const& command)
{
    auto from = to_skia_point(command.from);
    auto to = to_skia_point(command.to);
    auto& canvas = surface().canvas();

    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setStrokeWidth(command.thickness);
    paint.setColor(to_skia_color(command.color));

    switch (command.style) {
    case Gfx::LineStyle::Solid:
        break;
    case Gfx::LineStyle::Dotted: {
        auto length = command.to.distance_from(command.from);
        auto dot_count = floor(length / (static_cast<float>(command.thickness) * 2));
        auto interval = length / dot_count;
        SkScalar intervals[] = { 0, interval };
        paint.setPathEffect(SkDashPathEffect::Make(intervals, 0));
        paint.setStrokeCap(SkPaint::Cap::kRound_Cap);

        // NOTE: As Skia doesn't render a dot exactly at the end of a line, we need
        //       to extend it by less then an interval.
        auto direction = to - from;
        direction.normalize();
        to += direction * (interval / 2.0f);
        break;
    }
    case Gfx::LineStyle::Dashed: {
        auto length = command.to.distance_from(command.from) + command.thickness;
        auto dash_count = floor(length / static_cast<float>(command.thickness) / 4) * 2 + 1;
        auto interval = length / dash_count;
        SkScalar intervals[] = { interval, interval };
        paint.setPathEffect(SkDashPathEffect::Make(intervals, 0));

        auto direction = to - from;
        direction.normalize();
        from -= direction * (command.thickness / 2.0f);
        to += direction * (command.thickness / 2.0f);
        break;
    }
    }

    canvas.drawLine(from, to, paint);
}

// The backdrop filter is applied by the layer of the effect the command records under.
void DisplayListPlayerSkia::play_command(BackdropFilterRegion const&)
{
}

void DisplayListPlayerSkia::play_command(DrawRect const& command)
{
    auto const& rect = command.rect;
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setAntiAlias(true);
    paint.setStyle(SkPaint::kStroke_Style);
    paint.setStrokeWidth(1);
    paint.setColor(to_skia_color(command.color));
    canvas.drawRect(to_skia_rect(rect), paint);
}

void DisplayListPlayerSkia::play_command(PaintRadialGradient const& command)
{
    auto color_stop_colors = gradient_colors(command.color_stops);
    auto color_stop_positions = gradient_positions(command.color_stops);
    VERIFY(!color_stop_colors.is_empty());

    auto colors = to_skia_gradient_colors(color_stop_colors);

    auto const& rect = command.rect;
    auto center = to_skia_point(command.center.translated(command.rect.location()));

    auto const size = command.size.to_type<float>();
    SkMatrix matrix;
    // Skia does not support specifying of horizontal and vertical radius's separately,
    // so instead we apply scale matrix
    auto const aspect_ratio = size.width() / size.height();
    auto const sx = isinf(aspect_ratio) ? 1.0f : aspect_ratio;
    matrix.setScale(sx, 1.0f, center.x(), center.y());

    SkTileMode tile_mode = command.color_stops.repeating ? SkTileMode::kRepeat : SkTileMode::kClamp;

    auto color_space = SkColorSpace::MakeSRGB();
    auto interpolation = to_skia_interpolation(command.interpolation_method);
    SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { color_stop_positions.data(), color_stop_positions.size() }, tile_mode, color_space }, interpolation };
    auto shader = SkShaders::RadialGradient(center, size.height(), gradient, &matrix);

    SkPaint paint;
    paint.setDither(true);
    paint.setAntiAlias(true);
    paint.setShader(shader);
    apply_compositing_and_blending_operator(paint, command.compositing_and_blending_operator);
    surface().canvas().drawRect(to_skia_rect(rect), paint);
}

void DisplayListPlayerSkia::play_command(PaintConicGradient const& command)
{
    auto color_stop_colors = gradient_colors(command.color_stops);
    auto color_stop_positions = gradient_positions(command.color_stops);
    VERIFY(!color_stop_colors.is_empty());

    auto colors = to_skia_gradient_colors(color_stop_colors);

    auto const& rect = command.rect;
    auto center = command.position.translated(rect.location()).to_type<float>();

    SkMatrix matrix;
    matrix.setRotate(-90 + command.start_angle, center.x(), center.y());
    auto color_space = SkColorSpace::MakeSRGB();
    auto interpolation = to_skia_interpolation(command.interpolation_method);
    SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { color_stop_positions.data(), color_stop_positions.size() }, SkTileMode::kRepeat, color_space }, interpolation };
    // The stops' positions run from the first stop's fraction of a turn across as many turns as the gradient's span.
    auto start_degrees = command.first_stop_position * 360;
    auto end_degrees = (command.first_stop_position + command.repeat_length) * 360;
    auto shader = SkShaders::SweepGradient(to_skia_point(center), start_degrees, end_degrees, gradient, &matrix);

    SkPaint paint;
    paint.setDither(true);
    paint.setAntiAlias(true);
    paint.setShader(shader);
    apply_compositing_and_blending_operator(paint, command.compositing_and_blending_operator);
    surface().canvas().drawRect(to_skia_rect(rect), paint);
}

void DisplayListPlayerSkia::begin_isolated_group(RustFFI::IsolatedGroup const& group)
{
    auto& canvas = surface().canvas();
    canvas.save();
    canvas.clipRect(to_skia_rect(group.clip_rect), true);
    SkPaint group_paint;
    if (group.opacity < 1.0f)
        group_paint.setAlphaf(group.opacity);
    if (group.compositing_and_blending_operator != Gfx::CompositingAndBlendingOperator::Normal)
        group_paint.setBlender(Gfx::to_skia_blender(group.compositing_and_blending_operator));
    if (group.filter_bytes_size != 0)
        group_paint.setImageFilter(image_filter_from_bytes({ group.filter_bytes, group.filter_bytes_size }));
    canvas.saveLayer(nullptr, &group_paint);
}

void DisplayListPlayerSkia::begin_isolated_group_mask(Gfx::MaskKind mask_kind)
{
    SkPaint mask_paint;
    mask_paint.setBlender(Gfx::to_skia_blender(Gfx::CompositingAndBlendingOperator::DestinationIn));
    if (mask_kind == Gfx::MaskKind::Luminance)
        mask_paint.setColorFilter(SkLumaColorFilter::Make());
    surface().canvas().saveLayer(nullptr, &mask_paint);
}

void DisplayListPlayerSkia::end_isolated_group_mask()
{
    surface().canvas().restore();
}

void DisplayListPlayerSkia::end_isolated_group()
{
    auto& canvas = surface().canvas();
    canvas.restore();
    canvas.restore();
}

// Rasterize the records of SVG images, which stay the same for as long as the image's id does, at the resolution they
// were recorded at times the raster scale the replay gives, and reuse the snapshots.
// The first paint of an image rasterizes only the visible portion, so images replaced every frame do not paint
// clipped content. Later cache misses rasterize small images whole, so scrolled or sliced images hit one raster.
// NB: Use this path from the first paint. Direct replay and a cached raster can produce different pixels,
//     especially when a screenshot targets a CPU bitmap while the cached raster is rendered on the GPU.
//     The number of previous paints must not change how the image is rendered.
// Images with live content, or under rotated/skewed/mirrored transforms,
// replay directly. Near-integer placements at the raster's resolution avoid filtering; other placements resample.
RustFFI::VectorImageReplay DisplayListPlayerSkia::begin_vector_image(RustFFI::VectorImagePlacement const& command, bool requires_direct_replay)
{
    auto& canvas = surface().canvas();
    DisplayListResourceId vector_image_id { command.vector_image_id };
    auto total_matrix = canvas.getTotalMatrix();
    auto recorded_bounds = Gfx::IntRect { {}, command.recorded_size };
    auto raster_scale = max(command.raster_scale, 1);
    auto raster_bounds = Gfx::IntRect { {}, command.recorded_size.scaled(raster_scale) };
    if (m_skia_backend_context && total_matrix.isScaleTranslate() && total_matrix.getScaleX() > 0 && total_matrix.getScaleY() > 0
        && !command.rect.is_empty() && !recorded_bounds.is_empty()) {
        auto device_rect = total_matrix.mapRect(to_skia_rect(command.rect));
        constexpr float pixel_exact_epsilon = 1.f / 64.f;
        auto snapped_device_rect = SkRect::MakeLTRB(
            SkScalarRoundToScalar(device_rect.left()), SkScalarRoundToScalar(device_rect.top()),
            SkScalarRoundToScalar(device_rect.right()), SkScalarRoundToScalar(device_rect.bottom()));
        bool draws_pixel_exact = fabsf(device_rect.left() - snapped_device_rect.left()) <= pixel_exact_epsilon
            && fabsf(device_rect.top() - snapped_device_rect.top()) <= pixel_exact_epsilon
            && fabsf(snapped_device_rect.width() - static_cast<float>(raster_bounds.width())) <= pixel_exact_epsilon
            && fabsf(snapped_device_rect.height() - static_cast<float>(raster_bounds.height())) <= pixel_exact_epsilon;
        auto placement_device_rect = draws_pixel_exact ? snapped_device_rect : device_rect;
        auto placement = SkMatrix::RectToRect(SkRect::MakeWH(raster_bounds.width(), raster_bounds.height()), placement_device_rect);
        SkMatrix inverse_placement;
        if (!placement_device_rect.isEmpty() && placement.invert(&inverse_placement)) {
            auto visible_device_rect = SkRect::Make(canvas.getDeviceClipBounds());
            if (!visible_device_rect.intersect(placement_device_rect))
                return RustFFI::VectorImageReplay::Skipped;
            auto visible_in_raster_pixels = inverse_placement.mapRect(visible_device_rect);
            auto visible_rect_in_raster_pixels = Gfx::enclosing_int_rect(
                Gfx::FloatRect { visible_in_raster_pixels.left(), visible_in_raster_pixels.top(), visible_in_raster_pixels.width(), visible_in_raster_pixels.height() })
                                                     .intersected(raster_bounds);
            if (visible_rect_in_raster_pixels.is_empty())
                return RustFFI::VectorImageReplay::Skipped;

            auto draw_raster = [&](SkImage& image, Gfx::IntRect raster_rect) {
                auto source_rect = visible_rect_in_raster_pixels.translated(-raster_rect.location());
                auto destination_rect = placement.mapRect(to_skia_rect(visible_rect_in_raster_pixels));
                auto sampling = draws_pixel_exact ? SkSamplingOptions() : SkSamplingOptions(SkFilterMode::kLinear);
                SkPaint paint;
                if (command.apply_force_dark)
                    paint.setColorFilter(force_dark_image_color_filter());
                canvas.save();
                canvas.setMatrix(SkMatrix::I());
                canvas.drawImageRect(&image, to_skia_rect(source_rect), destination_rect, sampling, &paint, SkCanvas::kStrict_SrcRectConstraint);
                canvas.restore();
            };

            Gfx::IntRect raster_rect;
            if (auto cached_image = raster_cache().vector_image_raster(vector_image_id, raster_scale, m_skia_backend_context, visible_rect_in_raster_pixels, raster_rect)) {
                draw_raster(*cached_image, raster_rect);
                return RustFFI::VectorImageReplay::Skipped;
            }
            if (!requires_direct_replay) {
                constexpr size_t max_full_image_raster_bytes = 16 * MiB;
                constexpr int max_full_image_raster_dimension = 16384;
                constexpr size_t max_raster_bytes = 128 * MiB;
                auto byte_size = [](Gfx::IntRect const& rect) { return static_cast<size_t>(rect.width()) * rect.height() * 4; };
                bool rasterize_whole_image = raster_cache().has_rasterized_vector_image(vector_image_id, raster_scale)
                    && byte_size(raster_bounds) <= max_full_image_raster_bytes
                    && raster_bounds.width() <= max_full_image_raster_dimension
                    && raster_bounds.height() <= max_full_image_raster_dimension;
                auto raster_candidate_rect = rasterize_whole_image ? raster_bounds : visible_rect_in_raster_pixels;
                if (byte_size(raster_candidate_rect) <= max_raster_bytes
                    && raster_cache().reserve_vector_image_raster(vector_image_id, m_skia_backend_context, raster_candidate_rect)) {
                    // NB: When the raster can't be allocated, the records are replayed directly instead.
                    auto offscreen_surface_or_error = Gfx::PaintingSurface::try_create_with_size(
                        raster_candidate_rect.size(), Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, m_skia_backend_context);
                    if (offscreen_surface_or_error.is_error()) {
                        raster_cache().finish_vector_image_raster(vector_image_id, raster_scale, m_skia_backend_context, raster_candidate_rect, nullptr);
                    } else {
                        auto offscreen_surface = offscreen_surface_or_error.release_value();
                        offscreen_surface->canvas().clear(SK_ColorTRANSPARENT);
                        offscreen_surface->canvas().translate(-raster_candidate_rect.x(), -raster_candidate_rect.y());
                        offscreen_surface->canvas().scale(raster_scale, raster_scale);
                        m_surfaces.append(offscreen_surface);
                        m_raster_state->vector_images_in_progress.append({
                            .replay = RustFFI::VectorImageReplay::IntoRaster,
                            .vector_image_id = vector_image_id,
                            .raster_scale = raster_scale,
                            .raster_rect_in_raster_pixels = raster_candidate_rect,
                            .visible_rect_in_raster_pixels = visible_rect_in_raster_pixels,
                            .placement = placement,
                            .draws_pixel_exact = draws_pixel_exact,
                            .applies_force_dark = command.apply_force_dark,
                        });
                        return RustFFI::VectorImageReplay::IntoRaster;
                    }
                }
            }
        }
    }

    // The image is inverted as one picture, once its records have composited it, as a raster of it would be.
    if (command.apply_force_dark) {
        SkPaint paint;
        paint.setColorFilter(force_dark_image_color_filter());
        // Without bounds the layer would span the whole clip. A device pixel of margin covers the snapped placement.
        SkMatrix inverse;
        if (total_matrix.invert(&inverse)) {
            auto bounds = inverse.mapRect(total_matrix.mapRect(to_skia_rect(command.rect)).makeOutset(1, 1));
            canvas.saveLayer(&bounds, &paint);
        } else {
            canvas.saveLayer(nullptr, &paint);
        }
    } else {
        canvas.save();
    }
    // Axis-aligned content edges snap to the device pixel grid, the way integer-rect drawing
    // commands land there by construction — otherwise float rounding in the transform chain
    // leaves single-pixel antialiasing slivers along edges meant to be pixel-exact. The snapped
    // placement replaces the canvas matrix outright so no further float composition disturbs it.
    if (auto device_rect = total_matrix.mapRect(to_skia_rect(command.rect));
        total_matrix.isScaleTranslate() && total_matrix.getScaleX() > 0 && total_matrix.getScaleY() > 0 && !recorded_bounds.is_empty()
        && roundf(device_rect.right()) > roundf(device_rect.left()) && roundf(device_rect.bottom()) > roundf(device_rect.top())) {
        auto snapped_device_rect = SkRect::MakeLTRB(
            roundf(device_rect.left()), roundf(device_rect.top()), roundf(device_rect.right()), roundf(device_rect.bottom()));
        canvas.setMatrix(SkMatrix::RectToRect(SkRect::MakeWH(command.recorded_size.width(), command.recorded_size.height()), snapped_device_rect));
        canvas.clipRect(SkRect::MakeWH(command.recorded_size.width(), command.recorded_size.height()));
    } else {
        canvas.clipRect(to_skia_rect(command.rect));
        canvas.translate(command.rect.x(), command.rect.y());
        if (!recorded_bounds.is_empty() && !command.rect.is_empty())
            canvas.scale(command.rect.width() / command.recorded_size.width(), command.rect.height() / command.recorded_size.height());
    }
    m_raster_state->vector_images_in_progress.append({ .replay = RustFFI::VectorImageReplay::Directly });
    return RustFFI::VectorImageReplay::Directly;
}

void DisplayListPlayerSkia::end_vector_image()
{
    auto vector_image = m_raster_state->vector_images_in_progress.take_last();
    if (vector_image.replay == RustFFI::VectorImageReplay::Directly) {
        surface().canvas().restore();
        return;
    }
    VERIFY(vector_image.replay == RustFFI::VectorImageReplay::IntoRaster);
    auto offscreen_surface = m_surfaces.take_last();
    offscreen_surface->canvas().resetMatrix();
    auto image = raster_cache().finish_vector_image_raster(vector_image.vector_image_id, vector_image.raster_scale, m_skia_backend_context, vector_image.raster_rect_in_raster_pixels, offscreen_surface->sk_surface().makeImageSnapshot());
    if (!image)
        return;
    auto& canvas = surface().canvas();
    auto source_rect = vector_image.visible_rect_in_raster_pixels.translated(-vector_image.raster_rect_in_raster_pixels.location());
    auto destination_rect = vector_image.placement.mapRect(to_skia_rect(vector_image.visible_rect_in_raster_pixels));
    auto sampling = vector_image.draws_pixel_exact ? SkSamplingOptions() : SkSamplingOptions(SkFilterMode::kLinear);
    SkPaint paint;
    if (vector_image.applies_force_dark)
        paint.setColorFilter(force_dark_image_color_filter());
    canvas.save();
    canvas.setMatrix(SkMatrix::I());
    canvas.drawImageRect(image.get(), to_skia_rect(source_rect), destination_rect, sampling, &paint, SkCanvas::kStrict_SrcRectConstraint);
    canvas.restore();
}

void DisplayListPlayerSkia::push_clip(ReplayClip const& clip)
{
    auto& canvas = surface().canvas();
    canvas.save();
    clip_to_rounded_rect(canvas, clip.rect, clip.corner_radii, clip.mode == ClipMode::Difference ? SkClipOp::kDifference : SkClipOp::kIntersect);
}

void DisplayListPlayerSkia::push_clip_path(Gfx::PathData const& path, u64 path_identity, Gfx::WindingRule winding_rule)
{
    surface().canvas().save();
    // A path that stays the same keeps one Skia path, so caches that are keyed on it work.
    clip_path(raster_cache().clip_path(path_identity, path), winding_rule, true);
}

void DisplayListPlayerSkia::push_clip_path_bytes(ReadonlyBytes path_bytes, Gfx::WindingRule winding_rule, Compositing::ClipMode mode)
{
    surface().canvas().save();
    auto path = Gfx::skia_path_from_serialized_bytes(path_bytes);
    path.setFillType(to_skia_path_fill_type(winding_rule));
    surface().canvas().clipPath(path, mode == ClipMode::Difference ? SkClipOp::kDifference : SkClipOp::kIntersect, true);
}

void DisplayListPlayerSkia::push_transform(Gfx::AffineTransform const& transform)
{
    auto& canvas = surface().canvas();
    canvas.save();
    canvas.concat(to_skia_matrix(transform));
}

// https://drafts.fxtf.org/filter-effects-2/#BackdropFilterProperty
// Skia reads a layer's backdrop from the layer's parent, so the filtered backdrop has to become the
// layer's initial content here, where the layer is opened. The canvas clip is not narrowed to the
// backdrop region, since that would clip the box's overflowing content along with it.
void DisplayListPlayerSkia::push_layer(ReplayLayer const& layer)
{
    auto& canvas = surface().canvas();
    if (layer.can_draw_directly_for_lcd_text && m_surfaces.size() == 1 && !m_raster_state->opaque_text_background.isEmpty()) {
        canvas.save();
        return;
    }

    SkPaint paint;
    bool paint_has_effects = false;

    if (layer.opacity < 1.0f) {
        paint.setAlphaf(layer.opacity);
        paint_has_effects = true;
    }

    if (layer.blend_mode != Gfx::CompositingAndBlendingOperator::Normal) {
        paint.setBlender(Gfx::to_skia_blender(layer.blend_mode));
        paint_has_effects = true;
    }

    if (layer.filter_bytes_size) {
        paint.setImageFilter(layer_image_filter(layer));
        paint_has_effects = true;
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

    if (!paint_has_effects) {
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
sk_sp<SkImageFilter> DisplayListPlayerSkia::backdrop_image_filter(ReplayLayer const& layer, bool limited_to_region)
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

sk_sp<SkImageFilter> DisplayListPlayerSkia::layer_image_filter(ReplayLayer const& layer)
{
    ReadonlyBytes filter_bytes { layer.filter_bytes, layer.filter_bytes_size };
    return raster_cache().layer_image_filter(layer, [&] {
        return image_filter_from_bytes(filter_bytes);
    });
}

sk_sp<SkImageFilter> DisplayListPlayerSkia::image_filter_from_bytes(ReadonlyBytes filter_bytes, Optional<Gfx::FloatRect> blur_edge)
{
    return Gfx::to_skia_image_filter(filter_bytes, [&](u64 image_id) -> Gfx::DecodedImageFrame const& { return image_frame(ImageFrameResourceId { image_id }).frame(); }, blur_edge);
}

// A mask that applies to a box's filtered backdrop starts its layer with that backdrop, read from the
// layer's parent, as push_layer() does for an unmasked box. The box's opacity and blend mode then apply
// to the masked backdrop and content together.
void DisplayListPlayerSkia::push_mask(ReplayMask const& mask, ReplayLayer const* backdrop)
{
    auto& canvas = surface().canvas();
    canvas.save();
    canvas.clipRect(to_skia_rect(mask.rect.to_type<float>()), true);
    if (backdrop && backdrop->backdrop_filter_bytes_size) {
        SkPaint paint;
        if (backdrop->opacity < 1.0f)
            paint.setAlphaf(backdrop->opacity);
        if (backdrop->blend_mode != Gfx::CompositingAndBlendingOperator::Normal)
            paint.setBlender(Gfx::to_skia_blender(backdrop->blend_mode));
        canvas.saveLayer(SkCanvas::SaveLayerRec(nullptr, &paint, backdrop_image_filter(*backdrop, true).get(), 0));
        return;
    }
    canvas.saveLayer(nullptr, nullptr);
}

void DisplayListPlayerSkia::begin_mask_content(ReplayMask const& mask)
{
    auto& canvas = surface().canvas();
    SkPaint paint;
    paint.setBlender(Gfx::to_skia_blender(Gfx::CompositingAndBlendingOperator::DestinationIn));
    if (mask.kind == Gfx::MaskKind::Luminance)
        paint.setColorFilter(SkLumaColorFilter::Make());
    canvas.saveLayer(nullptr, &paint);
    canvas.save();
    canvas.clipRect(to_skia_rect(mask.rect.to_type<float>()));
}

void DisplayListPlayerSkia::pop_mask()
{
    auto& canvas = surface().canvas();
    canvas.restore();
    canvas.restore();
    canvas.restore();
    canvas.restore();
}

void DisplayListPlayerSkia::pop()
{
    surface().canvas().restore();
}

void DisplayListPlayerSkia::push_device_space_plane_clip(ReadonlySpan<Gfx::FloatVector3> polygon_vertices)
{
    Vector<SkPoint, 8> polygon_points;
    polygon_points.ensure_capacity(polygon_vertices.size());
    for (auto const& vertex : polygon_vertices)
        polygon_points.unchecked_append(Gfx::to_skia_point(vertex));

    auto& canvas = surface().canvas();
    canvas.save();
    canvas.setMatrix(SkM44());
    clip_path(SkPath::Polygon({ polygon_points.data(), polygon_points.size() }, true), Gfx::WindingRule::Nonzero, false);
}

void DisplayListPlayerSkia::set_matrix(Gfx::FloatMatrix4x4 const& matrix)
{
    surface().canvas().setMatrix(to_skia_matrix4x4(matrix));
}

Gfx::FloatMatrix4x4 DisplayListPlayerSkia::canvas_matrix() const
{
    return to_gfx_matrix4x4(surface().canvas().getLocalToDevice());
}

void DisplayListPlayerSkia::clip_path(SkPath path, Gfx::WindingRule winding_rule, bool anti_aliased)
{
    path.setFillType(to_skia_path_fill_type(winding_rule));
    surface().canvas().clipPath(path, anti_aliased);
}

bool DisplayListPlayerSkia::would_be_fully_clipped_by_painter(Gfx::IntRect rect) const
{
    return surface().canvas().quickReject(to_skia_rect(rect));
}

Gfx::IntRect DisplayListPlayerSkia::device_clip_bounds() const
{
    auto bounds = surface().canvas().getDeviceClipBounds();
    return { bounds.x(), bounds.y(), bounds.width(), bounds.height() };
}

}
