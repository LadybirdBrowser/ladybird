/*
 * Copyright (c) 2024-2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <Compositor/DrawnResources.h>
#include <Compositor/Forward.h>
#include <Compositor/VideoFrameView.h>
#include <LibCompositing/DisplayList/DisplayListCommand.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/RustFFI.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Rect.h>
#include <LibMedia/VideoSinkHandle.h>

class GrDirectContext;
class SkCanvas;
class SkColorFilter;
class SkImage;
class SkImageFilter;
class SkPaint;
class SkPath;
template<typename T>
class sk_sp;

namespace Compositor {

// The color filter force-dark runs classified images through: the same Oklab lightness inversion the solid colors
// take — as a Skia runtime effect. Exposed so a benchmark can time the shipped effect, rather than a copy of it.
sk_sp<SkColorFilter> force_dark_image_color_filter();

using PresentedScrollbar = Compositing::RustFFI::PresentedScrollbar;

// What a painting draws with: the fonts, and the caches of what the painter makes from them and from the rest. It draws
// no image frame without `image_frames`, no canvas without `canvas_surfaces`, and no video without
// `current_video_frame`. Whoever keeps the resources keeps them for longer than the painters that draw with them.
struct PainterResources {
    // The GPU the painter makes images and rasters for, which is none for a painting on the CPU.
    RefPtr<Gfx::SkiaBackendContext> skia_backend_context;
    DrawnFonts const& fonts;
    DisplayListRasterCache& raster_cache;
    DrawnImageFrames const* image_frames { nullptr };
    OwnedCanvasSurfaces const* canvas_surfaces { nullptr };
    // Answers the frame that a video sink shows now, which is null for a sink that shows none.
    Function<Optional<RetainedVideoFrame>(Media::VideoSinkHandle)> current_video_frame;
};

struct PainterOptions {
    bool allows_lcd_text { false };
    // How much brighter than white the surface can show an image with a gain map, which is 1 where it cannot.
    float gain_map_headroom { 1.f };
};

// Paints with Skia whatever a Rust replay draws through the raster painter it is handed. It knows nothing of the
// visual context tree, scroll offsets or frames: every value it gets is resolved for what it draws. A painter is made
// for one painting, into the surface, from the matrix and the clip, and with the resources that it is made with. The
// painting ends with it, which leaves the canvas of the surface as the painter found it.
class SkiaPainter final {
    AK_MAKE_NONCOPYABLE(SkiaPainter);
    AK_MAKE_NONMOVABLE(SkiaPainter);

public:
    AK_ALLOC_WITH_KMALLOC;

    SkiaPainter(Gfx::PaintingSurface&, Compositing::RustFFI::CanvasAtStart const&, PainterResources const&, PainterOptions);
    ~SkiaPainter();

    // What the Rust replay drives the painter through.
    Compositing::RustFFI::FfiRasterPainter raster_painter();

    // Sets the matrix and the clip that drawing into a canvas starts with.
    static void start_canvas(SkCanvas&, Compositing::RustFFI::CanvasAtStart const&);

private:
    struct PainterCallbacks;

    Gfx::PaintingSurface& surface() const { return *m_surface; }
    Gfx::Font const& font(Compositing::FontResourceId id) const { return m_resources.fonts.font(id); }
    Compositing::RegisteredImageFrame const& image_frame(Compositing::ImageFrameResourceId id) const { return m_resources.image_frames->image_frame(id); }
    DisplayListRasterCache& raster_cache() const { return m_resources.raster_cache; }

    ReadonlyBytes inline_data(Compositing::DisplayListDataSpan span) const
    {
        VERIFY(static_cast<size_t>(span.offset) + span.size <= m_current_command_payload.size());
        return m_current_command_payload.slice(span.offset, span.size);
    }
    template<typename T>
    ReadonlySpan<T> inline_objects(Compositing::DisplayListDataSpan span) const
    {
        static_assert(alignof(T) <= Compositing::display_list_payload_alignment);
        auto bytes = inline_data(span);
        VERIFY(bytes.size() % sizeof(T) == 0);
        VERIFY(reinterpret_cast<FlatPtr>(bytes.data()) % alignof(T) == 0);
        return { reinterpret_cast<T const*>(bytes.data()), bytes.size() / sizeof(T) };
    }

    void play_command_bytes(Compositing::DisplayListCommandType, ReadonlyBytes payload);
#define DECLARE_PLAY_COMMAND(command_type) \
    void play_command(Compositing::command_type const&);
    ENUMERATE_DISPLAY_LIST_COMMANDS_PLAYED_AS_RECORDED(DECLARE_PLAY_COMMAND)
#undef DECLARE_PLAY_COMMAND

    void set_matrix(Gfx::FloatMatrix4x4 const&);
    void push_clip(Compositing::ReplayClip const&);
    void push_clip_path(Gfx::PathData const&, u64 path_identity, Gfx::WindingRule);
    void push_clip_path_bytes(ReadonlyBytes, Gfx::WindingRule, Compositing::ClipMode);
    void push_transform(Gfx::AffineTransform const&);
    void push_layer(Compositing::ReplayLayer const&);
    void pop();
    void push_device_space_plane_clip(ReadonlySpan<Gfx::FloatVector3> polygon_vertices);
    void fill_rect(Compositing::RustFFI::ResolvedFillRect const&);
    void fill_rect_with_rounded_corners(Compositing::RustFFI::ResolvedFillRectWithRoundedCorners const&);
    void paint_scrollbar(PresentedScrollbar const&);
    void draw_composited_context(Compositing::RustFFI::CompositedContextDraw const&);
    // Has the Rust replay paint a raster, through the painter that is made for the raster.
    struct RasterContent {
        void (*paint)(void* context, Compositing::RustFFI::FfiRasterPainter*);
        void* context;
    };
    void paint_raster(Gfx::PaintingSurface&, Compositing::RustFFI::CanvasAtStart const&, RasterContent);
    void play_command_with_tile(Compositing::DisplayListCommandType, ReadonlyBytes payload, Compositing::RustFFI::TileRaster const&, RasterContent);
    // The raster the cache holds of the tile, or one that is painted now. Null where no surface can hold the tile.
    sk_sp<SkImage> raster_of_tile(Compositing::RustFFI::TileRaster const&, RasterContent);
    void draw_repeated_tile(Compositing::DrawRepeatedTile const&, sk_sp<SkImage> tile_raster);
    void fill_path(Compositing::FillPath const&, sk_sp<SkImage> pattern_tile_raster);
    void stroke_path(Compositing::StrokePath const&, sk_sp<SkImage> pattern_tile_raster);
    bool draw_vector_image_from_raster(Compositing::RustFFI::VectorImagePlacement const&, bool may_make_raster, RasterContent);
    void draw_surface(Compositing::RustFFI::SurfaceDraw const&);

    void clip_path(SkPath, Gfx::WindingRule, bool anti_aliased);

    SkPaint paint_style_to_skia_paint(Compositing::DisplayListPaintStyle const&, Gfx::FloatRect const& bounding_rect, sk_sp<SkImage> pattern_tile_raster);
    sk_sp<SkImageFilter> layer_image_filter(Compositing::ReplayLayer const&);
    sk_sp<SkImageFilter> backdrop_image_filter(Compositing::ReplayLayer const&, bool limited_to_region);
    sk_sp<SkImageFilter> image_filter_from_bytes(ReadonlyBytes, Optional<Gfx::FloatRect> blur_edge = {});
    SkPath path_from_data(Compositing::DisplayListDataSpan) const;
    ReadonlySpan<Color> gradient_colors(Compositing::DisplayListGradientColorStops) const;
    ReadonlySpan<float> gradient_positions(Compositing::DisplayListGradientColorStops) const;

    PainterResources const& m_resources;
    PainterOptions m_options;
    NonnullRefPtr<Gfx::PaintingSurface> m_surface;
    Compositing::RustFFI::CanvasAtStart m_canvas_at_start;
    ReadonlyBytes m_current_command_payload;

    int m_save_count_of_canvas_before_painting { 0 };
    // How many levels the save stack of the canvas had as the painting began. A fill at that level passed through no
    // clip but the one that the painting began with.
    int m_save_count_of_canvas_at_start { 0 };
    // Whole pixels of the surface under an opaque fill, where text can be drawn with LCD antialiasing. Empty until the
    // painting draws such a fill.
    Gfx::IntRect m_opaque_text_background;
};

}
