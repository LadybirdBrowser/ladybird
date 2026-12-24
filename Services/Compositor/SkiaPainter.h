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
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <Compositor/DrawnResources.h>
#include <Compositor/Forward.h>
#include <Compositor/VideoFrameView.h>
#include <LibCompositing/RustFFI.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Rect.h>
#include <LibMedia/VideoSinkHandle.h>

class GrDirectContext;
class SkCanvas;
class SkColorFilter;
class SkColorSpace;
class SkImage;
class SkImageFilter;
class SkPaint;
class SkShader;
struct SkRect;
struct SkSamplingOptions;
class SkPath;
template<typename T>
class sk_sp;

namespace Compositor {

// The color filter force-dark runs classified images through: the same Oklab lightness inversion the solid colors
// take — as a Skia runtime effect. Exposed so a benchmark can time the shipped effect, rather than a copy of it.
sk_sp<SkColorFilter> force_dark_image_color_filter(bool as_fill = false);

// What a painting draws with, and the caches of what the painter makes of it. A draw of what is missing draws nothing.
// Whoever keeps the resources keeps them for longer than the painters that draw with them.
class PainterResources {
public:
    // The GPU the painter makes images and rasters for, which is none for a painting on the CPU.
    virtual RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context() const = 0;
    virtual Gfx::FFI::FontFacts const* font(Compositing::FontResourceId) const = 0;
    virtual Optional<DrawnImageFrame> image_frame(Compositing::ImageFrameResourceId) const = 0;
    virtual sk_sp<SkImage> image_of_image_frame(Gfx::DecodedImageFrame const&, Compositing::ImageFrameResourceId) const = 0;
    virtual sk_sp<SkImage> image_of_canvas(Gfx::PaintingSurface const&) const = 0;
    // The image of a frame of the video sink, which can be larger than the frame, whose size it gives.
    virtual sk_sp<SkImage> image_of_video_frame(Media::VideoSinkHandle, LadybirdMediaRustVideoFrame const*, Gfx::IntSize& visible_size) const = 0;
    virtual DisplayListRasterCache* raster_cache() const { return nullptr; }
    virtual DrawnResources const* drawn_resources() const { return nullptr; }

protected:
    ~PainterResources() = default;
};

class DisplayListPainterResources final : public PainterResources {
public:
    DisplayListPainterResources(RefPtr<Gfx::SkiaBackendContext>, DrawnResources const&, DisplayListRasterCache&);

    RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context() const override { return m_skia_backend_context; }
    Gfx::FFI::FontFacts const* font(Compositing::FontResourceId) const override;
    Optional<DrawnImageFrame> image_frame(Compositing::ImageFrameResourceId) const override;
    sk_sp<SkImage> image_of_image_frame(Gfx::DecodedImageFrame const&, Compositing::ImageFrameResourceId) const override;
    sk_sp<SkImage> image_of_canvas(Gfx::PaintingSurface const&) const override;
    sk_sp<SkImage> image_of_video_frame(Media::VideoSinkHandle, LadybirdMediaRustVideoFrame const*, Gfx::IntSize& visible_size) const override;
    DisplayListRasterCache* raster_cache() const override { return &m_raster_cache; }
    DrawnResources const* drawn_resources() const override { return &m_drawn_resources; }

private:
    RefPtr<Gfx::SkiaBackendContext> m_skia_backend_context;
    DrawnResources const& m_drawn_resources;
    DisplayListRasterCache& m_raster_cache;
};

struct PainterOptions {
    // How much brighter than white the surface can show an image with a gain map, which is 1 where it cannot.
    float gain_map_headroom { 1.f };
    // A canvas gives its colors in the color space of its surface, where a display list gives them in sRGB.
    bool colors_are_in_surface_color_space { false };
    bool draws_text_unhinted_and_uncached { false };
};

// Paints with Skia whatever a Rust replay draws through the raster painter it is handed. It knows nothing of the
// visual context tree, scroll offsets or frames: every value it gets is resolved for what it draws. A painter is made
// for one painting, or for all that a 2D canvas draws, into the surface, from the matrix and the clip, and with the
// resources that it is made with. It leaves the canvas of the surface as it found it.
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
    SkCanvas& canvas_for_drawing();
    // What only the painter of a display list draws with.
    DisplayListRasterCache& raster_cache() const { return *m_resources.raster_cache(); }

    void draw_glyph_run(Compositing::RustFFI::GlyphRunDraw const&, Compositing::RustFFI::FfiPaint const&);
    void bounds_of_glyph_run(Compositing::RustFFI::GlyphRunDraw const&, Gfx::FloatRect&);
    struct FoundImage;
    struct ImageUse {
        void (*use_image)(void* context, void const* image);
        void* context;
    };
    void with_image(Compositing::RustFFI::FfiImageSource const&, ImageUse);
    void draw_image(FoundImage const&, Compositing::RustFFI::ImageDraw const&);

    void set_matrix(Gfx::FloatMatrix4x4 const&);
    void push_clip(Compositing::ReplayClip const&);
    void push_clip_path(Gfx::PathData const&, u64 path_identity, Gfx::WindingRule);
    void clip_path_bytes(ReadonlyBytes, Gfx::WindingRule, Compositing::ClipMode);
    void push_transform(Gfx::AffineTransform const&);
    void push_layer(Compositing::ReplayLayer const&);
    void pop();
    void push_device_space_plane_clip(ReadonlySpan<Gfx::FloatVector3> polygon_vertices);
    // Has the Rust replay paint a raster, through the painter that is made for the raster.
    struct RasterContent {
        void (*paint)(void* context, Compositing::RustFFI::FfiRasterPainter*);
        void* context;
    };
    sk_sp<SkImage> make_raster(Gfx::IntSize, Compositing::RustFFI::CanvasAtStart const&, RasterContent);
    void draw_raster(SkImage&, Compositing::RustFFI::RasterDraw const&);
    OwnPtr<Gfx::DecodedImageFrame> paint_image_frame(Gfx::IntSize, Compositing::RustFFI::CanvasAtStart const&, RasterContent);
    sk_sp<SkShader> gain_map_shader_for(Gfx::DecodedImageFrame const&, Compositing::ImageFrameResourceId, sk_sp<SkImage> const&, Gfx::FloatRect const&, SkRect const&, SkSamplingOptions const&) const;
    sk_sp<SkShader> image_pattern_shader(SkImage&, Compositing::RustFFI::FfiPaint const&, Optional<DrawnImageFrame> const& = {});
    Optional<SkPaint> skia_paint_of(Compositing::RustFFI::FfiPaint const&);
    void fill(Compositing::RustFFI::FfiShape const&, Compositing::RustFFI::FfiPaint const&);
    void stroke(Compositing::RustFFI::FfiShape const&, Compositing::RustFFI::Stroke const&, Compositing::RustFFI::FfiPaint const&);
    void draw_surface(Compositing::RustFFI::SurfaceDraw const&);

    void clip_path(SkPath, Gfx::WindingRule, bool anti_aliased);

    sk_sp<SkImageFilter> layer_image_filter(Compositing::ReplayLayer const&);
    sk_sp<SkImageFilter> backdrop_image_filter(Compositing::ReplayLayer const&, bool limited_to_region);
    sk_sp<SkImageFilter> image_filter_from_bytes(ReadonlyBytes, Optional<Gfx::FloatRect> blur_edge = {});

    PainterResources const& m_resources;
    PainterOptions m_options;
    NonnullRefPtr<Gfx::PaintingSurface> m_surface;
    SkColorSpace* m_color_space_of_colors { nullptr };
    Compositing::RustFFI::CanvasAtStart m_canvas_at_start;

    int m_save_count_of_canvas_before_painting { 0 };
    RefPtr<SkColorFilter> m_single_image_filter;
    int m_save_count_before_image_filter { 0 };
};

}
