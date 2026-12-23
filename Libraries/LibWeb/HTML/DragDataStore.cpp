/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

namespace Web::HTML {

// Mirrors NativeDragImage in Bindings/Rust/src/html/drag_data_store.rs, which takes over the reference to the connection
// and the snapshot. The connection is null for an image that shows nothing.
struct NativeDragImage {
    Compositor::CompositorConnection* connection { nullptr };
    u64 snapshot_token { 0 };
    double width { 0 };
    double height { 0 };
    double hot_spot_x { 0 };
    double hot_spot_y { 0 };
};

extern "C" {

// Called by Bindings/Rust/src/html/drag_data_store.rs.
void web_drag_data_store_delete_byte_buffer(ByteBuffer*);
bool web_drag_data_store_generate_drag_image(DOM::Element&, NativeDragImage*);
bool web_drag_data_store_generate_default_feedback(DOM::Element&, double drag_origin_x, double drag_origin_y, NativeDragImage*);
bool web_drag_data_store_compositor_context(DOM::Document const&, u64* context_id, double* device_pixels_per_css_pixel);
}

void web_drag_data_store_delete_byte_buffer(ByteBuffer* owner)
{
    delete owner;
}

static NativeDragImage hand_over(Optional<Compositor::Snapshot> const& snapshot, CSSPixelSize size, CSSPixelPoint hot_spot = {})
{
    if (!snapshot.has_value())
        return {};
    snapshot->connection.ref();
    return {
        .connection = &snapshot->connection,
        .snapshot_token = snapshot->token,
        .width = size.width().to_double(),
        .height = size.height().to_double(),
        .hot_spot_x = hot_spot.x().to_double(),
        .hot_spot_y = hot_spot.y().to_double(),
    };
}

bool web_drag_data_store_generate_drag_image(DOM::Element& element, NativeDragImage* image)
{
    auto& page = element.document().page();
    if (!page.has_compositor_host())
        return false;
    auto& compositor_host = page.compositor_host();

    if (auto* image_element = as_if<HTMLImageElement>(element)) {
        CSSPixelSize natural_size { DOM::RustFFI::rust_html_image_natural_width(image_element), DOM::RustFFI::rust_html_image_natural_height(image_element) };
        if (natural_size.is_empty())
            return true;
        auto device_size = natural_size.to_type<double>().scaled(page.client().device_pixels_per_css_pixel()).to_rounded<int>();
        if (auto frame = shown_image_of(*image_element)->default_frame(device_size); frame.has_value())
            *image = hand_over(Painting::snapshot_image_frame(compositor_host, *frame, device_size), natural_size);
        return true;
    }

    if (auto* canvas = as_if<HTMLCanvasElement>(element)) {
        // NB: A 2D canvas without a box presents nothing on its own.
        if (canvas_context_mode(*canvas) == CanvasContextMode::TwoD)
            present_canvas_context(*canvas);
        else
            prepare_canvas_for_compositing(*canvas);
        compositor_host.flush_canvas_2d_stream();
        auto size = canvas_bitmap_size(*canvas);
        if (size.is_empty())
            return false;
        // NB: The output bitmap of an ImageBitmapRenderingContext is drawn as the image of the canvas.
        auto const* bitmap_renderer_frame = canvas_bitmap_renderer_frame(*canvas);
        auto snapshot = bitmap_renderer_frame
            ? Painting::snapshot_image_frame(compositor_host, *bitmap_renderer_frame, size)
            : Painting::snapshot_canvas(compositor_host, compositor_canvas_id(*canvas), size);
        *image = hand_over(snapshot, size.to_type<CSSPixels>());
        return true;
    }

    auto snapshot = element.document().snapshot_element(element);
    if (!snapshot.has_value())
        return false;
    *image = hand_over(snapshot->snapshot, snapshot->size);
    return true;
}

bool web_drag_data_store_generate_default_feedback(DOM::Element& element, double drag_origin_x, double drag_origin_y, NativeDragImage* image)
{
#if defined(AK_OS_MACOS)
    static constexpr CSSPixels MAXIMUM_IMAGE_DIMENSION = 400;
#else
    static constexpr CSSPixels MAXIMUM_IMAGE_DIMENSION = 200;
#endif
    Optional<CSSPixelSize> maximum_size;
    if (is<HTMLImageElement>(element))
        maximum_size = CSSPixelSize { MAXIMUM_IMAGE_DIMENSION, MAXIMUM_IMAGE_DIMENSION };
    CSSPixelPoint drag_origin { CSSPixels(drag_origin_x), CSSPixels(drag_origin_y) };
    auto snapshot = element.document().snapshot_element(element, maximum_size, drag_origin);
    if (!snapshot.has_value())
        return false;
    *image = hand_over(snapshot->snapshot, snapshot->size, snapshot->point_in_raster);
    return true;
}

// The context that the compositor shows the document in, if any.
bool web_drag_data_store_compositor_context(DOM::Document const& document, u64* context_id, double* device_pixels_per_css_pixel)
{
    auto navigable = document.navigable();
    if (!navigable || !navigable->has_compositor_context())
        return false;
    *context_id = navigable->compositor_context().id().value();
    *device_pixels_per_css_pixel = document.page().client().device_pixels_per_css_pixel();
    return true;
}

}
