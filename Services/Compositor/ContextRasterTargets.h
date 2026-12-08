/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/DisplayListRasterCache.h>
#include <Compositor/DrawnResources.h>
#include <Compositor/PresentableSurface.h>
#include <LibGfx/Size.h>
#include <LibMedia/VideoSinkHandle.h>

namespace Gfx {

class SkiaBackendContext;

}

namespace Compositor {

// What the frames of a context are painted with and into: its backing stores, the resources and raster caches that its
// page and the overlays draw with, and the surfaces that the window server shows above its frames. Which frame is
// painted, and what of it, is decided by the presenting logic in Rust.
class ContextRasterTargets {
    AK_MAKE_NONCOPYABLE(ContextRasterTargets);
    AK_MAKE_NONMOVABLE(ContextRasterTargets);

public:
    explicit ContextRasterTargets(OwnedCanvasSurfaces);

    DrawnFonts& fonts() { return m_fonts; }
    DrawnImageFrames& image_frames() { return m_image_frames; }
    bool describe_display_list_fonts(ReadonlySpan<Compositing::DisplayListFontDescription>, Compositing::RegisteredTypefaces const&);
    void retain_only_fonts(ReadonlySpan<u64> font_ids, bool keep_described_fonts);
    void retain_only_image_frames(ReadonlySpan<u64> image_frame_ids);
    DisplayListRasterCache& raster_cache() { return m_raster_cache; }
    OwnedCanvasSurfaces const& canvas_surfaces() const { return m_canvas_surfaces; }

    // The fonts that the overlays draw with, apart from those of the page.
    DrawnFonts const& overlay_fonts() const { return m_overlay_fonts; }
    DisplayListRasterCache& overlay_raster_cache() { return m_overlay_raster_cache; }
    // Shapes a label of the overlays, in a font that the overlays' fonts then hold, and hands it to the receiver, which
    // hears nothing where no font draws the label.
    void shape_overlay_label(Optional<StringView> font_family, float font_size_in_points, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*));

    // The video sinks of the scene and of a previous list that can still be presented.
    bool set_drawn_video_sinks(ReadonlySpan<u64> scene_handles, ReadonlySpan<u64> previous_handles);
    HashTable<Media::VideoSinkHandle> const& scene_video_sinks() const { return m_scene_video_sinks; }
    HashTable<Media::VideoSinkHandle> const& drawn_video_sinks() const { return m_drawn_video_sinks; }
    bool draws_video_sink(Media::VideoSinkHandle handle) const { return m_drawn_video_sinks.contains(handle); }

private:
    DrawnFonts m_fonts;
    HashTable<u64> m_described_font_ids;
    DrawnImageFrames m_image_frames;
    DisplayListRasterCache m_raster_cache;
    OwnedCanvasSurfaces m_canvas_surfaces;
    DrawnFonts m_overlay_fonts;
    DisplayListRasterCache m_overlay_raster_cache;
    HashTable<Media::VideoSinkHandle> m_scene_video_sinks;
    HashTable<Media::VideoSinkHandle> m_drawn_video_sinks;
};

}
