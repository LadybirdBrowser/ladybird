/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImage.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/WebIDL/AbstractOperations.h>

// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
void web_html_canvas_element_bitmap_size(Web::DOM::Node const*, Gfx::IntSize* out_size);
bool web_html_canvas_element_is_origin_clean(Web::DOM::Node const*);
Gfx::DecodedImageFrame* web_html_canvas_element_frame(Web::DOM::Node const*);
bool web_html_canvas_element_canvas_id(Web::DOM::Node const*, u64* out_canvas_id);
Gfx::DecodedImageFrame const* web_html_canvas_element_bitmap_renderer_frame(Web::DOM::Node const*);
void web_html_canvas_element_did_change_dimensions(Web::DOM::Node*);
void web_html_canvas_element_present(Web::DOM::Node*);
bool web_html_canvas_element_flush_webgl_commands(Web::DOM::Node*);
void web_html_canvas_element_ensure_backing_storage(Web::DOM::Node*);
void web_html_canvas_element_discard_backing_storage(Web::DOM::Node*);
void web_html_canvas_element_notify_backing_storage_lost(Web::DOM::Node*);
}

namespace Web::HTML {

static HashMap<Compositing::CanvasId, UniqueNodeID>& placeholder_canvas_elements()
{
    static NeverDestroyed<HashMap<Compositing::CanvasId, UniqueNodeID>> elements;
    return *elements;
}

HTMLCanvasElement::HTMLCanvasElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLCanvasElement::~HTMLCanvasElement() = default;

void HTMLCanvasElement::initialize_element()
{
    document().page().register_canvas_element({}, unique_id());
}

void HTMLCanvasElement::finalize()
{
    // The remote canvas context belongs to the 2D context; tear it down with the
    // element, since nothing will reach the context afterwards.
    web_html_canvas_element_discard_backing_storage(this);
    if (m_placeholder_canvas_id.has_value()) {
        placeholder_canvas_elements().remove(*m_placeholder_canvas_id);
        if (document().page().has_compositor_host())
            document().page().compositor_host().release_placeholder_canvas(*m_placeholder_canvas_id);
    }
    Base::finalize();
    document().page().unregister_canvas_element({}, unique_id());
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
WebIDL::UnsignedLong HTMLCanvasElement::width() const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/html/canvas.rs.
    return DOM::RustFFI::rust_html_canvas_width(this);
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
WebIDL::UnsignedLong HTMLCanvasElement::height() const
{
    // NB: libweb_rust runs the algorithm, see Rust/src/html/canvas.rs.
    return DOM::RustFFI::rust_html_canvas_height(this);
}

Gfx::DecodedImageFrame const* HTMLCanvasElement::bitmap_renderer_frame() const
{
    return web_html_canvas_element_bitmap_renderer_frame(this);
}

// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
GC::Ref<MediaCapture::MediaStream> HTMLCanvasElement::capture_stream(Optional<double> frame_request_rate)
{
    // The resulting media stream has a single video CanvasCaptureMediaStreamTrack that matches the dimensions of
    // the canvas element.
    m_capture_sources.remove_all_matching([](auto const& source) { return !source->has_tracks(); });
    auto source = MediaCapture::CanvasCaptureSource::create(*this, frame_request_rate);
    m_capture_sources.append(source);
    auto track = MediaCapture::CanvasCaptureMediaStreamTrack::create(*this, source);
    auto stream = MediaCapture::MediaStream::create();
    stream->add_track(track);

    // A new frame is captured when the stream is created, so that it shows the canvas as it is.
    source->request_frame();
    return stream;
}

void HTMLCanvasElement::notify_capture_sources_about_changed_content()
{
    if (m_capture_sources.is_empty())
        return;
    m_capture_sources.remove_all_matching([](auto const& source) { return !source->has_tracks(); });
    for (auto const& source : m_capture_sources)
        source->canvas_content_changed();
}

void HTMLCanvasElement::did_change_canvas_content()
{
    set_canvas_content_dirty();
    notify_capture_sources_about_changed_content();

    // NB: The output bitmap of an ImageBitmapRenderingContext reaches the Compositor in the paint facts of the canvas,
    //     so the display list has to record the canvas again.
    if (context_mode() == ContextMode::BitmapRenderer) {
        Painting::push_canvas_paint_facts(*this);
        set_needs_repaint(InvalidateDisplayList::PaintCommands);
        return;
    }

    // NB: Don't request a display list recording here: the new content reaches the compositor through the canvas
    // surface registry when the canvas is presented.
    set_needs_repaint(InvalidateDisplayList::No);
}

void HTMLCanvasElement::did_create_canvas_backing_storage()
{
    auto& page = document().page();
    if (page.has_compositor_host()) {
        if (auto* connection = page.compositor_host().compositor_connection()) {
            m_canvas_connection_serial = connection->serial();
            for (auto& source : m_capture_sources)
                source->did_create_backing_storage(*connection);
        }
    }

    // The canvas has content to paint from now on, which a layout that reached it before has to hear of.
    Painting::push_canvas_paint_facts(*this);
    set_needs_repaint(InvalidateDisplayList::PaintCommands);
}

// https://drafts.csswg.org/css-font-loading/#font-source
CSS::FontComputer& HTMLCanvasElement::canvas_font_computer()
{
    // 1. If object's font style source object is a canvas element, return the element's node document.
    return document().font_computer();
}

CSS::ColorResolutionStyle HTMLCanvasElement::canvas_color_resolution_style()
{
    document().update_style_for_element(*this, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
    return CSS::ColorResolutionStyle::for_element(*this);
}

CSSPixelRect HTMLCanvasElement::canvas_viewport_rect() const
{
    if (auto navigable = this->navigable())
        return navigable->viewport_rect();
    return {};
}

CSS::ComputationContext HTMLCanvasElement::canvas_font_computation_context()
{
    DOM::AbstractElement abstract_element { *this };
    Optional<CSS::Length::ResolutionContext> length_resolution_context;

    if (is_connected() && this->navigable()) {
        length_resolution_context = CSS::Length::ResolutionContext::for_element(abstract_element);
    } else {
        // NB: This is similar to the document's LRC but using the default canvas context font size of 10px
        CSS::Length::FontMetrics font_metrics { 10, Platform::FontPlugin::the().default_font(8)->pixel_metrics(), CSS::InitialValues::line_height() };

        CSSPixelRect viewport_rect;
        if (auto navigable = this->navigable())
            viewport_rect = navigable->viewport_rect();

        length_resolution_context = {
            .viewport_rect = viewport_rect,
            .font_metrics = font_metrics,
            .root_font_metrics = font_metrics
        };
    }

    return CSS::ComputationContext {
        .length_resolution_context = length_resolution_context.value(),

        // NB: We require a abstract element here since tree counting functions are allowed in font values unlike for
        //     OffscreenCanvas
        .abstract_element = abstract_element,

        // NB: We don't require a color scheme since this is only used for resolving font values, not colors
        .color_scheme = {}
    };
}

void HTMLCanvasElement::attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(local_name, old_value, value, namespace_);

    if (local_name.is_one_of(HTML::AttributeNames::width, HTML::AttributeNames::height)) {
        web_html_canvas_element_did_change_dimensions(this);
        Painting::push_canvas_paint_facts(*this);
        set_needs_layout_update(DOM::SetNeedsLayoutReason::HTMLCanvasElementWidthOrHeightChange);
    }
}

Gfx::IntSize HTMLCanvasElement::bitmap_size_for_canvas() const
{
    Gfx::IntSize size;
    web_html_canvas_element_bitmap_size(this, &size);
    return size;
}

Compositor::CompositorConnection* HTMLCanvasElement::canvas_compositor() const
{
    if (!document().page().has_compositor_host())
        return nullptr;
    // A replacement Compositor can give the same id to a different canvas before this context is restored.
    auto* connection = document().page().compositor_host().compositor_connection();
    if (!connection || m_canvas_connection_serial != connection->serial())
        return nullptr;
    return connection;
}

Optional<Compositing::CanvasId> HTMLCanvasElement::canvas_id() const
{
    if (is_placeholder())
        return m_placeholder_canvas_id;
    u64 canvas_id = 0;
    if (!web_html_canvas_element_canvas_id(this, &canvas_id))
        return {};
    return Compositing::CanvasId { canvas_id };
}

void HTMLCanvasElement::set_canvas_content_dirty()
{
    m_canvas_content_dirty = true;
}

void HTMLCanvasElement::prepare_for_compositing()
{
    // OPTIMIZATION: Nothing shows a 2D canvas that has no box, and its readbacks read what it drew rather than what it
    //               presented, so what it draws stays unpresented until it has a box. That spares the Compositor a
    //               copy of every frame it draws, which for a canvas that draws in memory is an upload. The rendering
    //               update lays out before it prepares canvases, so a canvas presents in the update that gives it a box.
    if (context_mode() == ContextMode::TwoD && !has_layout_box())
        return;

    if (m_canvas_content_dirty) {
        m_canvas_content_dirty = false;
        present_context();
    }
    Painting::push_canvas_paint_facts(*this);
}

void HTMLCanvasElement::present_context()
{
    web_html_canvas_element_present(this);
}

bool HTMLCanvasElement::flush_webgl_commands()
{
    return web_html_canvas_element_flush_webgl_commands(this);
}

void HTMLCanvasElement::notify_compositor_backing_storage_lost()
{
    web_html_canvas_element_notify_backing_storage_lost(this);
}

Optional<Gfx::IntSize> HTMLCanvasElement::canvas_surface_content_size() const
{
    if (!canvas_id().has_value())
        return {};

    auto size = bitmap_size_for_canvas();
    if (size.is_empty())
        return {};
    return size;
}

void HTMLCanvasElement::ensure_backing_storage()
{
    web_html_canvas_element_ensure_backing_storage(this);
}

bool HTMLCanvasElement::link_placeholder(u64& out_canvas_id, u64& out_secret)
{
    VERIFY(is_placeholder());
    if (!document().page().has_compositor_host())
        return false;
    auto& compositor_host = document().page().compositor_host();
    auto placeholder_link = compositor_host.allocate_placeholder_canvas(bitmap_size_for_canvas());
    if (!placeholder_link.has_value())
        return false;
    if (auto* connection = compositor_host.compositor_connection())
        m_canvas_connection_serial = connection->serial();
    m_placeholder_canvas_id = placeholder_link->canvas_id;
    placeholder_canvas_elements().set(placeholder_link->canvas_id, unique_id());
    out_canvas_id = placeholder_link->canvas_id.value();
    out_secret = placeholder_link->secret;
    notify_capture_sources_about_changed_content();
    return true;
}

void HTMLCanvasElement::placeholder_frame_committed(Compositing::CanvasId canvas_id, Gfx::IntSize size, bool origin_clean)
{
    auto element_id = placeholder_canvas_elements().get(canvas_id);
    if (!element_id.has_value())
        return;
    if (auto* element = as_if<HTMLCanvasElement>(DOM::Node::from_unique_id(*element_id)))
        element->did_commit_placeholder_frame(size, origin_clean);
}

void HTMLCanvasElement::did_commit_placeholder_frame(Gfx::IntSize size, bool origin_clean)
{
    m_placeholder_frame_is_origin_clean = origin_clean;
    notify_capture_sources_about_changed_content();

    queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(GC::Heap::the(), GC::captures(*this, size.width(), size.height()), [](auto& self, auto& width, auto& height) {
        if (self.width() != static_cast<WebIDL::UnsignedLong>(width))
            self.set_attribute_value(HTML::AttributeNames::width, Utf16String::number(width));
        if (self.height() != static_cast<WebIDL::UnsignedLong>(height))
            self.set_attribute_value(HTML::AttributeNames::height, Utf16String::number(height));
    }));
}

Optional<Gfx::DecodedImageFrame> HTMLCanvasElement::placeholder_frame(Gfx::IntSize size)
{
    if (!m_placeholder_canvas_id.has_value() || !document().page().has_compositor_host())
        return {};
    auto placeholder_pixels = document().page().compositor_host().read_placeholder_canvas_pixels(*m_placeholder_canvas_id, { {}, size });
    m_placeholder_frame_is_origin_clean = placeholder_pixels.origin_clean;
    if (!placeholder_pixels.bitmap || placeholder_pixels.bitmap->size() != size)
        return {};
    auto frame = Gfx::DecodedImageFrame::create(*placeholder_pixels.bitmap);
    if (frame.is_error())
        return {};
    return frame.release_value();
}

Optional<Gfx::DecodedImageFrame> HTMLCanvasElement::get_frame_from_surface()
{
    auto frame = adopt_own_if_nonnull(web_html_canvas_element_frame(this));
    if (!frame)
        return {};
    return move(*frame);
}

// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
bool HTMLCanvasElement::is_origin_clean() const
{
    return web_html_canvas_element_is_origin_clean(this);
}

}

// What the members of HTMLCanvasElement that the Rust bindings implement ask of it, in
// Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
Gfx::DecodedImageFrame* web_html_canvas_element_placeholder_frame(Web::DOM::Node*, i32 width, i32 height);
bool web_html_canvas_element_placeholder_frame_is_origin_clean(Web::DOM::Node*);
void web_html_canvas_element_prepare_for_compositing(Web::DOM::Node*);
void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node*, GC::Cell*, void (*steps)(void*));
}

Gfx::DecodedImageFrame* web_html_canvas_element_placeholder_frame(Web::DOM::Node* node, i32 width, i32 height)
{
    auto frame = static_cast<Web::HTML::HTMLCanvasElement&>(*node).placeholder_frame({ width, height });
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

bool web_html_canvas_element_placeholder_frame_is_origin_clean(Web::DOM::Node* node)
{
    return static_cast<Web::HTML::HTMLCanvasElement&>(*node).placeholder_frame_is_origin_clean();
}

void web_html_canvas_element_prepare_for_compositing(Web::DOM::Node* node)
{
    static_cast<Web::HTML::HTMLCanvasElement&>(*node).prepare_for_compositing();
}

void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node* node, GC::Cell* cell, void (*steps)(void*))
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    canvas.queue_an_element_task(Web::HTML::Task::Source::CanvasBlobSerializationTask, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

// NB: This has the layout of PlaceholderLink in Libraries/LibWeb/Bindings/Rust/src/html/offscreen_canvas.rs.
struct PlaceholderLink {
    u64 canvas_id;
    u64 secret;
};

extern "C" {
void web_html_canvas_element_did_set_context(Web::DOM::Node*);
bool web_html_canvas_element_link_placeholder(Web::DOM::Node*, PlaceholderLink* out_link);
Web::Bindings::RustInterfaceCell* web_html_canvas_element_capture_stream(Web::DOM::Node*, bool has_frame_request_rate, double frame_request_rate);
}

Web::Bindings::RustInterfaceCell* web_html_canvas_element_capture_stream(Web::DOM::Node* node, bool has_frame_request_rate, double frame_request_rate)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    if (!canvas.is_origin_clean())
        return nullptr;
    return canvas.capture_stream(has_frame_request_rate ? Optional<double> { frame_request_rate } : Optional<double> {}).ptr();
}

void web_html_canvas_element_did_set_context(Web::DOM::Node* node)
{
    // NB: Paint timing reads from the facts whether the canvas has a context.
    Web::Painting::push_canvas_paint_facts(static_cast<Web::HTML::HTMLCanvasElement&>(*node));
}

bool web_html_canvas_element_link_placeholder(Web::DOM::Node* node, PlaceholderLink* out_link)
{
    return static_cast<Web::HTML::HTMLCanvasElement&>(*node).link_placeholder(out_link->canvas_id, out_link->secret);
}
