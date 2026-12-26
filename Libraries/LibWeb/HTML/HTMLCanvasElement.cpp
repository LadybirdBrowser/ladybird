/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/Compositor/CompositorRustFFI.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>

extern "C" {
// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
void web_html_canvas_element_bitmap_size(Web::DOM::Node const*, Gfx::IntSize* out_size);
bool web_html_canvas_element_canvas_id(Web::DOM::Node const*, u64* out_canvas_id);
Gfx::DecodedImageFrame* web_html_canvas_element_frame(Web::DOM::Node const*);
Web::DOM::Node* web_html_canvas_element_of_placeholder_canvas(u64 canvas_id, bool origin_clean);

// Declared in Bindings/Rust/src/html/html_canvas_element.rs.
Web::Compositor::CompositorConnection* web_html_canvas_element_compositor_connection(Web::DOM::Node*);
void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node*, GC::Cell*, void (*steps)(void*));
void web_html_canvas_element_push_paint_facts(Web::DOM::Node*);
Web::Bindings::RustInterfaceCell* web_html_canvas_element_capture_stream(Web::DOM::Node*, bool has_frame_request_rate, double frame_request_rate);
}

namespace Web::HTML {

struct CanvasCaptureSources {
    AK_ALLOC_WITH_KMALLOC;

public:
    Vector<NonnullRefPtr<MediaCapture::CanvasCaptureSource>> sources;
};

static CanvasCaptureSources* canvas_capture_sources(HTMLCanvasElement const& canvas)
{
    return static_cast<CanvasCaptureSources*>(DOM::RustFFI::rust_html_canvas_capture_sources(&canvas));
}

// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
static GC::Ref<MediaCapture::MediaStream> capture_stream(HTMLCanvasElement& canvas, Optional<double> frame_request_rate)
{
    // The resulting media stream has a single video CanvasCaptureMediaStreamTrack that matches the dimensions of
    // the canvas element.
    auto* capture_sources = canvas_capture_sources(canvas);
    if (!capture_sources) {
        capture_sources = make<CanvasCaptureSources>().leak_ptr();
        DOM::RustFFI::rust_html_canvas_set_capture_sources(&canvas, capture_sources);
    }
    capture_sources->sources.remove_all_matching([](auto const& source) { return !source->has_tracks(); });
    auto source = MediaCapture::CanvasCaptureSource::create(canvas, frame_request_rate);
    capture_sources->sources.append(source);
    auto track = MediaCapture::CanvasCaptureMediaStreamTrack::create(canvas, source);
    auto stream = MediaCapture::MediaStream::create();
    stream->add_track(track);

    // A new frame is captured when the stream is created, so that it shows the canvas as it is.
    source->request_frame();
    return stream;
}

static void notify_capture_sources_about_changed_content(HTMLCanvasElement& canvas)
{
    auto* capture_sources = canvas_capture_sources(canvas);
    if (!capture_sources)
        return;
    capture_sources->sources.remove_all_matching([](auto const& source) { return !source->has_tracks(); });
    for (auto const& source : capture_sources->sources)
        source->canvas_content_changed();
}

void canvas_content_changed(HTMLCanvasElement& canvas)
{
    notify_capture_sources_about_changed_content(canvas);

    // NB: The output bitmap of an ImageBitmapRenderingContext reaches the Compositor in the paint facts of the canvas,
    //     so the display list has to record the canvas again.
    if (canvas_context_mode(canvas) == CanvasContextMode::BitmapRenderer) {
        Painting::push_canvas_paint_facts(canvas);
        canvas.set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return;
    }

    // NB: Don't request a display list recording here: the new content reaches the compositor through the canvas
    // surface registry when the canvas is presented.
    canvas.set_needs_repaint(InvalidateDisplayList::No);
}

void did_create_canvas_backing_storage(HTMLCanvasElement& canvas)
{
    if (auto* connection = web_html_canvas_element_compositor_connection(&canvas)) {
        DOM::RustFFI::rust_html_canvas_set_connection_serial(&canvas, Compositor::RustFFI::compositor_connection_serial(connection));
        if (auto* capture_sources = canvas_capture_sources(canvas)) {
            for (auto& source : capture_sources->sources)
                source->did_create_backing_storage(*connection);
        }
    }

    // The canvas has content to paint from now on, which a layout that reached it before has to hear of.
    Painting::push_canvas_paint_facts(canvas);
    canvas.set_needs_repaint(InvalidateDisplayList::PaintCommands);
}

Gfx::IntSize canvas_bitmap_size(HTMLCanvasElement const& canvas)
{
    Gfx::IntSize size;
    web_html_canvas_element_bitmap_size(&canvas, &size);
    return size;
}

Compositor::CompositorConnection* canvas_compositor(HTMLCanvasElement const& canvas)
{
    // A replacement Compositor can give the same id to a different canvas before this context is restored.
    auto* connection = web_html_canvas_element_compositor_connection(const_cast<HTMLCanvasElement*>(&canvas));
    if (!connection || !DOM::RustFFI::rust_html_canvas_has_connection_serial(&canvas, Compositor::RustFFI::compositor_connection_serial(connection)))
        return nullptr;
    return connection;
}

Optional<Compositing::CanvasId> compositor_canvas_id(HTMLCanvasElement const& canvas)
{
    u64 canvas_id = 0;
    if (!web_html_canvas_element_canvas_id(&canvas, &canvas_id))
        return {};
    return Compositing::CanvasId { canvas_id };
}

Optional<Gfx::IntSize> canvas_surface_content_size(HTMLCanvasElement const& canvas)
{
    if (!compositor_canvas_id(canvas).has_value())
        return {};

    auto size = canvas_bitmap_size(canvas);
    if (size.is_empty())
        return {};
    return size;
}

void placeholder_canvas_frame_committed(Compositing::CanvasId canvas_id, Gfx::IntSize size, bool origin_clean)
{
    auto* node = web_html_canvas_element_of_placeholder_canvas(canvas_id.value(), origin_clean);
    if (!node)
        return;
    auto& canvas = as<HTMLCanvasElement>(*node);
    notify_capture_sources_about_changed_content(canvas);

    canvas.queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(canvas, size.width(), size.height()), [](auto& canvas, auto& width, auto& height) {
        if (DOM::RustFFI::rust_html_canvas_width(&canvas) != static_cast<WebIDL::UnsignedLong>(width))
            canvas.set_attribute_value(HTML::AttributeNames::width, Utf16String::number(width));
        if (DOM::RustFFI::rust_html_canvas_height(&canvas) != static_cast<WebIDL::UnsignedLong>(height))
            canvas.set_attribute_value(HTML::AttributeNames::height, Utf16String::number(height));
    }));
}

Optional<Gfx::DecodedImageFrame> canvas_frame(HTMLCanvasElement const& canvas)
{
    auto frame = adopt_own_if_nonnull(web_html_canvas_element_frame(&canvas));
    if (!frame)
        return {};
    return move(*frame);
}

}

namespace Web::DOM {

void RustFFI::web_html_canvas_element_register(Node* canvas)
{
    canvas->document().page().register_canvas_element(canvas->unique_id());
}

void RustFFI::web_html_canvas_element_unregister(Node* canvas)
{
    canvas->document().page().unregister_canvas_element(canvas->unique_id());
}

void RustFFI::web_html_canvas_element_drop_capture_sources(void* capture_sources)
{
    (void)adopt_own(*static_cast<HTML::CanvasCaptureSources*>(capture_sources));
}

}

Web::Compositor::CompositorConnection* web_html_canvas_element_compositor_connection(Web::DOM::Node* node)
{
    auto& page = node->document().page();
    return page.has_compositor_host() ? page.compositor_host().compositor_connection() : nullptr;
}

void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node* node, GC::Cell* cell, void (*steps)(void*))
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    canvas.queue_an_element_task(Web::HTML::Task::Source::CanvasBlobSerializationTask, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

Web::Bindings::RustInterfaceCell* web_html_canvas_element_capture_stream(Web::DOM::Node* node, bool has_frame_request_rate, double frame_request_rate)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    if (!Web::HTML::is_canvas_origin_clean(canvas))
        return nullptr;
    return Web::HTML::capture_stream(canvas, has_frame_request_rate ? Optional<double> { frame_request_rate } : Optional<double> {}).ptr();
}

void web_html_canvas_element_push_paint_facts(Web::DOM::Node* node)
{
    Web::Painting::push_canvas_paint_facts(static_cast<Web::HTML::HTMLCanvasElement&>(*node));
}
