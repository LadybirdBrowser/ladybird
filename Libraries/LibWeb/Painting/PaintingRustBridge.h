/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/Compositor/NavigablePresenter.h>
#include <LibWeb/Compositor/Snapshot.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Painting/DisplayListDumpOptions.h>
#include <LibWeb/Painting/DisplayListRecording.h>
#include <LibWeb/Painting/FlexboxInspectorOverlay.h>
#include <LibWeb/Painting/GridInspectorOverlay.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWeb/Painting/PaintableTypes.h>

namespace Web::Compositor {

class CompositorHost;
struct FlightPresentation;

}

namespace Web::Painting {

struct ImagePaint;
struct ImagePaintRequest;

WEB_API Utf16String dump_stacking_context_tree(Layout::BegunRead const&, DOM::Document const&);
WEB_API void dump_layout_tree(StringBuilder&, Layout::Node const&, bool interactive);

WEB_API Compositing::RustFFI::FfiVisualContextTreeInputs visual_context_tree_inputs(DOM::Document&);
WEB_API void register_geometry_host(Layout::NodeArena&);
struct InspectorOverlayInputs {
    Layout::Node const* highlighted_layout_node { nullptr };
    Color tooltip_color;
    Color tooltip_text_color;
    Color tooltip_border_color;
    struct GridHighlight {
        Layout::Node const* layout_node { nullptr };
        GridInspectorOverlayOptions options;
    };
    struct FlexHighlight {
        Layout::Node const* layout_node { nullptr };
        FlexboxInspectorOverlayOptions options;
    };
    Vector<GridHighlight> grid_highlights;
    Vector<FlexHighlight> flex_highlights;
    Optional<CSSPixelRect> caret_debug_rect;
};

struct ElementSnapshot {
    Compositor::Snapshot snapshot;
    CSSPixelSize size;
    CSSPixelPoint point_in_raster;
};

// Starts recording the document's viewport against its visual context tree, of the structural epoch given, unless it has
// no box to record. Records the document's viewport for the host to publish, or, given `committed`, the presentation of
// the navigable's next frame, commits the frame to the render owner, which presents it beside the event loop.
WEB_API Optional<DisplayListRecording> start_rust_display_list_recording(Layout::BegunRead const&, DOM::Document&, u64 visual_context_tree_structural_epoch, Optional<Gfx::Color> surface_clear_color, PaintCommandCacheMode, HTML::PaintConfig const&, InspectorOverlayInputs const&, Optional<Compositor::FlightPresentation> committed = {});
// Has the compositor keep a snapshot of the box `layout_node` of the document alone, scaled down to fit in
// `maximum_size`, if given. Returns the snapshot, its size after that scale, and where `point_in_viewport` lands in it.
WEB_API Optional<ElementSnapshot> snapshot_element(Layout::BegunRead const&, DOM::Document&, Layout::Node const&, Optional<CSSPixelSize> maximum_size = {}, Optional<CSSPixelPoint> point_in_viewport = {});
// Captures the image of an element with a box for a view transition into `image`, which Rust lends, see
// render_state_capture_view_transition_image().
void capture_view_transition_image(Layout::BegunRead const&, DOM::Document&, Layout::Node const&, bool is_document_element, void* image);
// Commits the navigable's next frame, which keeps the display list the compositor has, to the render owner, which
// presents it with `presentation` beside the event loop.
WEB_API void commit_unrecorded_frame(Layout::BegunRead const&, DOM::Document&, Compositor::FlightPresentation presentation);
// Renders the SVG images of the document's committed frame that waits for them, which only the main thread renders, and
// hands the frame back to the Paint thread, which presents it with them.
WEB_API void render_vector_images(Layout::BegunRead const&, DOM::Document&);
// Publishes the recording, which has landed and stands.
WEB_API void publish_rust_display_list_recording(Layout::BegunRead const&, DOM::Document&);
// Dumps the display list the document recorded last.
WEB_API Utf16String serialize_painting_dump(Layout::BegunRead const&, DOM::Document const&, DisplayListDumpOptions const&);

struct OwnersOfVisualContextNodes {
    // Zero for a document without a visual context tree.
    u64 structural_epoch { 0 };
    // By the position of each node among the spatial nodes and then the effect nodes asked of, empty for a node without
    // a live owner.
    Vector<String> owners;
};
// Describes the boxes that own the nodes of the document's visual context tree, as the boxes describe themselves.
WEB_API OwnersOfVisualContextNodes describe_owners_of_visual_context_nodes(DOM::Document const&, ReadonlySpan<u32> spatial_node_indices, ReadonlySpan<u32> effect_node_indices);

WEB_API Layout::RustFFI::FfiVectorImageKey vector_image_key_to_ffi(VectorImageKey const&);
// Has the compositor rasterize `paint` into `target` as `request` asks, which must be a shareable BGRA8888 bitmap with
// premultiplied alpha. Returns false if nothing was drawn.
WEB_API bool rasterize_image_paint(Compositor::CompositorHost const&, ImagePaint const&, ImagePaintRequest const&, double device_pixels_per_css_pixel, NonnullRefPtr<Gfx::Bitmap> target);
// Has the compositor rasterize one image frame drawn into the destination rectangle, in device pixels, into `target`.
WEB_API bool rasterize_image_frame(Compositor::CompositorHost const&, Gfx::DecodedImageFrame const&, Gfx::FloatRect const& dest_rect, Gfx::ScalingMode, NonnullRefPtr<Gfx::Bitmap> target);
// Has the compositor keep a snapshot of the size, at most 8192 pixels on a side, that an image frame or what a canvas
// shows fills.
WEB_API Optional<Compositor::Snapshot> snapshot_image_frame(Compositor::CompositorHost const&, Gfx::DecodedImageFrame const&, Gfx::IntSize);
WEB_API Optional<Compositor::Snapshot> snapshot_canvas(Compositor::CompositorHost const&, Optional<Compositing::CanvasId>, Gfx::IntSize);

}
