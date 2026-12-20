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
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWeb/WebGL/WebGL2RenderingContext.h>
#include <LibWeb/WebGL/WebGLRenderingContext.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/DOMException.h>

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
    if (auto context = canvas_rendering_context_2d())
        context->discard_backing_storage();
    if (m_placeholder_canvas_id.has_value()) {
        placeholder_canvas_elements().remove(*m_placeholder_canvas_id);
        if (document().page().has_compositor_host())
            document().page().compositor_host().release_placeholder_canvas(*m_placeholder_canvas_id);
    }
    Base::finalize();
    document().page().unregister_canvas_element({}, unique_id());
}

void HTMLCanvasElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_context);
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
WebIDL::UnsignedLong HTMLCanvasElement::width() const
{
    // The width and height IDL attributes must reflect the respective content attributes of the same name, with the same defaults.
    // https://html.spec.whatwg.org/multipage/canvas.html#obtain-numeric-values
    // The rules for parsing non-negative integers must be used to obtain their numeric values.
    // If an attribute is missing, or if parsing its value returns an error, then the default value must be used instead.
    // The width attribute defaults to 300
    if (auto width_string = get_attribute(HTML::AttributeNames::width); width_string.has_value()) {
        if (auto width = parse_non_negative_integer(*width_string); width.has_value() && *width <= 2147483647)
            return *width;
    }

    return 300;
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
WebIDL::UnsignedLong HTMLCanvasElement::height() const
{
    // The width and height IDL attributes must reflect the respective content attributes of the same name, with the same defaults.
    // https://html.spec.whatwg.org/multipage/canvas.html#obtain-numeric-values
    // The rules for parsing non-negative integers must be used to obtain their numeric values.
    // If an attribute is missing, or if parsing its value returns an error, then the default value must be used instead.
    // the height attribute defaults to 150
    if (auto height_string = get_attribute(HTML::AttributeNames::height); height_string.has_value()) {
        if (auto height = parse_non_negative_integer(*height_string); height.has_value() && *height <= 2147483647)
            return *height;
    }

    return 150;
}

void HTMLCanvasElement::reset_context_to_default_state()
{
    m_context.visit(
        [](GC::Ref<CanvasRenderingContext2D>& context) {
            context->reset_to_default_state();
        },
        [](GC::Ref<WebGL::WebGLRenderingContext>& context) {
            context->reset_to_default_state();
        },
        [](GC::Ref<WebGL::WebGL2RenderingContext>& context) {
            context->reset_to_default_state();
        },
        [](GC::Ref<ImageBitmapRenderingContext>&) {
            // NB: An ImageBitmapRenderingContext has no state to reset.
        },
        [](Empty) {
            // Do nothing.
        });
}

Canvas2DContextBase* HTMLCanvasElement::canvas_2d_context() const
{
    return canvas_rendering_context_2d().ptr();
}

ImageBitmapRenderingContext* HTMLCanvasElement::canvas_bitmap_renderer_context() const
{
    if (auto const* context = m_context.get_pointer<GC::Ref<ImageBitmapRenderingContext>>())
        return context->ptr();
    return nullptr;
}

WebGL::WebGLRenderingContextBase* HTMLCanvasElement::canvas_webgl_context() const
{
    return m_context.visit(
        [](GC::Ref<WebGL::WebGLRenderingContext> const& context) -> WebGL::WebGLRenderingContextBase* { return context.ptr(); },
        [](GC::Ref<WebGL::WebGL2RenderingContext> const& context) -> WebGL::WebGLRenderingContextBase* { return context.ptr(); },
        [](auto const&) -> WebGL::WebGLRenderingContextBase* { return nullptr; });
}

Page& HTMLCanvasElement::canvas_page()
{
    return document().page();
}

EnvironmentSettingsObject& HTMLCanvasElement::canvas_relevant_settings_object() const
{
    return HTML::relevant_settings_object(*this);
}

GC::Ptr<Bindings::Wrappable> HTMLCanvasElement::canvas_relevant_global_impl() const
{
    return document().window();
}

// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
WebIDL::ExceptionOr<GC::Ref<MediaCapture::MediaStream>> HTMLCanvasElement::capture_stream(Optional<double> frame_request_rate)
{
    // If frameRequestRate is negative, then the User Agent MUST throw a NotSupportedError.
    if (frame_request_rate.has_value() && (*frame_request_rate < 0 || isnan(*frame_request_rate)))
        return WebIDL::NotSupportedError::create("The frame rate can't be negative"_utf16);

    // If the origin-clean flag of the canvas is false, then the User Agent MUST throw a SecurityError.
    if (!is_origin_clean())
        return WebIDL::SecurityError::create("Canvas is not origin-clean"_utf16);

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
    if (canvas_bitmap_renderer_context()) {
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
    if (canvas_page().has_compositor_host()) {
        if (auto* connection = canvas_page().compositor_host().compositor_connection()) {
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

void HTMLCanvasElement::notify_context_about_canvas_size_change()
{
    m_context.visit(
        [&](GC::Ref<CanvasRenderingContext2D>& context) {
            context->set_size(bitmap_size_for_canvas());
        },
        [&](GC::Ref<WebGL::WebGLRenderingContext>& context) {
            context->set_size(bitmap_size_for_canvas());
        },
        [&](GC::Ref<WebGL::WebGL2RenderingContext>& context) {
            context->set_size(bitmap_size_for_canvas());
        },
        [](GC::Ref<ImageBitmapRenderingContext>&) {
            // NB: A blank output bitmap takes the size of the canvas when something reads it, and a valid one keeps
            //     the size of its bitmap data.
        },
        [](Empty) {
            // Do nothing.
        });
    Painting::push_canvas_paint_facts(*this);
}

WebIDL::ExceptionOr<void> HTMLCanvasElement::set_width(unsigned value)
{
    if (m_is_placeholder)
        return WebIDL::InvalidStateError::create("Cannot resize a placeholder canvas"_utf16);

    if (value > 2147483647)
        value = 300;

    set_attribute_value(HTML::AttributeNames::width, Utf16String::number(value));
    notify_context_about_canvas_size_change();
    reset_context_to_default_state();
    return {};
}

WebIDL::ExceptionOr<void> HTMLCanvasElement::set_height(WebIDL::UnsignedLong value)
{
    if (m_is_placeholder)
        return WebIDL::InvalidStateError::create("Cannot resize a placeholder canvas"_utf16);

    if (value > 2147483647)
        value = 150;

    set_attribute_value(HTML::AttributeNames::height, Utf16String::number(value));
    notify_context_about_canvas_size_change();
    reset_context_to_default_state();
    return {};
}

void HTMLCanvasElement::attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(local_name, old_value, value, namespace_);

    if (local_name.is_one_of(HTML::AttributeNames::width, HTML::AttributeNames::height)) {
        notify_context_about_canvas_size_change();
        reset_context_to_default_state();
        set_needs_layout_update(DOM::SetNeedsLayoutReason::HTMLCanvasElementWidthOrHeightChange);
    }
}

extern "C" void web_html_canvas_element_create_2d_context(DOM::Node&);

void HTMLCanvasElement::create_2d_context()
{
    web_html_canvas_element_create_2d_context(*this);
}

void HTMLCanvasElement::set_context(RenderingContext context)
{
    VERIFY(m_context.has<Empty>());
    VERIFY(!m_is_placeholder);
    m_context = context;
    // NB: Paint timing reads from the facts whether the canvas has a context.
    Painting::push_canvas_paint_facts(*this);
}

Gfx::IntSize HTMLCanvasElement::bitmap_size_for_canvas() const
{
    // NB: A valid output bitmap of an ImageBitmapRenderingContext keeps the size of its bitmap data.
    if (auto* context = canvas_bitmap_renderer_context(); context && !context->is_blank()) {
        if (auto const* frame = context->frame())
            return { frame->width(), frame->height() };
        return {};
    }
    return bitmap_size_for_dimensions(width(), height());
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
    if (m_is_placeholder)
        return m_placeholder_canvas_id;
    if (auto context = canvas_rendering_context_2d())
        return context->canvas_id();
    if (auto* webgl_context = canvas_webgl_context(); webgl_context && !webgl_context->is_context_lost())
        return webgl_context->canvas_id();
    return {};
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
    if (canvas_rendering_context_2d() && !has_layout_box())
        return;

    if (m_canvas_content_dirty) {
        m_canvas_content_dirty = false;

        m_context.visit(
            [](GC::Ref<CanvasRenderingContext2D>& context) {
                context->prepare_for_compositing();
            },
            [](GC::Ref<WebGL::WebGLRenderingContext>& context) {
                context->prepare_for_compositing();
            },
            [](GC::Ref<WebGL::WebGL2RenderingContext>& context) {
                context->prepare_for_compositing();
            },
            [](GC::Ref<ImageBitmapRenderingContext>&) {
                // NB: The output bitmap reaches the Compositor with the display list, as the paint facts of the canvas.
            },
            [](Empty) {
                // Do nothing.
            });
    }
    Painting::push_canvas_paint_facts(*this);
}

// Defined in Bindings/Rust/src/canvas_2d/exports.rs.
extern "C" void web_canvas_2d_context_notify_backing_storage_lost(Bindings::RustInterfaceCell*);

void HTMLCanvasElement::notify_compositor_backing_storage_lost()
{
    if (auto context_2d = canvas_rendering_context_2d())
        web_canvas_2d_context_notify_backing_storage_lost(context_2d.ptr());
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
    if (auto context = canvas_rendering_context_2d())
        context->ensure_backing_storage();
}

bool HTMLCanvasElement::become_placeholder(u64& out_canvas_id, u64& out_secret)
{
    VERIFY(!m_is_placeholder);
    VERIFY(m_context.has<Empty>());
    m_is_placeholder = true;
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

Optional<Gfx::DecodedImageFrame> HTMLCanvasElement::get_srgb_frame_from_surface()
{
    if (!m_is_placeholder)
        return CanvasHost::get_srgb_frame_from_surface();

    auto size = bitmap_size_for_canvas();
    if (size.is_empty())
        return {};

    if (m_placeholder_canvas_id.has_value() && document().page().has_compositor_host()) {
        auto placeholder_pixels = document().page().compositor_host().read_placeholder_canvas_pixels(*m_placeholder_canvas_id, { {}, size });
        m_placeholder_frame_is_origin_clean = placeholder_pixels.origin_clean;
        if (placeholder_pixels.bitmap && placeholder_pixels.bitmap->size() == size) {
            if (auto frame = Gfx::DecodedImageFrame::create(*placeholder_pixels.bitmap); !frame.is_error())
                return frame.release_value();
        }
    }
    return CanvasHost::get_srgb_frame_from_surface();
}

// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
bool HTMLCanvasElement::is_origin_clean() const
{
    if (m_is_placeholder)
        return m_placeholder_frame_is_origin_clean;
    return CanvasHost::is_origin_clean();
}

}

// What the members of HTMLCanvasElement that the Rust bindings implement ask of it, in
// Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
bool web_html_canvas_element_frame_for_serialization(Web::DOM::Node*, FlatPtr type, Gfx::DecodedImageFrame** out_frame);
Gfx::DecodedImageFrame* web_html_canvas_element_frame_from_surface(Web::DOM::Node*);
void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node*, GC::Cell*, void (*steps)(void*));
}

bool web_html_canvas_element_frame_for_serialization(Web::DOM::Node* node, FlatPtr type, Gfx::DecodedImageFrame** out_frame)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    if (!canvas.is_origin_clean())
        return false;
    auto frame = canvas.get_frame_for_serialization(Utf16String::from_raw(type));
    // NB: Reading the bitmap of a placeholder canvas element tells whether it is origin-clean.
    if (!canvas.is_origin_clean())
        return false;
    *out_frame = frame.has_value() ? new Gfx::DecodedImageFrame { frame.release_value() } : nullptr;
    return true;
}

Gfx::DecodedImageFrame* web_html_canvas_element_frame_from_surface(Web::DOM::Node* node)
{
    auto frame = static_cast<Web::HTML::HTMLCanvasElement&>(*node).get_frame_from_surface();
    if (!frame.has_value())
        return nullptr;
    return new Gfx::DecodedImageFrame { frame.release_value() };
}

void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node* node, GC::Cell* cell, void (*steps)(void*))
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    canvas.queue_an_element_task(Web::HTML::Task::Source::CanvasBlobSerializationTask, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
// NB: This has the order of CanvasContextMode in Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
enum class CanvasContextMode : u8 {
    None,
    TwoD,
    BitmapRenderer,
    WebGL,
    WebGL2,
    Placeholder,
};

// NB: This has the layout of PlaceholderLink in Libraries/LibWeb/Bindings/Rust/src/html/offscreen_canvas.rs.
struct PlaceholderLink {
    u64 canvas_id;
    u64 secret;
};

// NB: This has the layout of CanvasElementContext in Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
struct CanvasElementContext {
    CanvasContextMode mode;
    Web::HTML::CanvasHost* host;
    GC::Ptr<Web::Bindings::RustInterfaceCell> context;
    i32 width;
    i32 height;
};

extern "C" {
void web_html_canvas_element_context(Web::DOM::Node*, CanvasElementContext* out_context);
void web_html_canvas_element_set_context(Web::DOM::Node*, CanvasContextMode, Web::Bindings::RustInterfaceCell* context);
bool web_html_canvas_element_become_placeholder(Web::DOM::Node*, u32* out_width, u32* out_height, PlaceholderLink* out_link);
}

void web_html_canvas_element_context(Web::DOM::Node* node, CanvasElementContext* out_context)
{
    using namespace Web;
    auto& canvas = static_cast<HTML::HTMLCanvasElement&>(*node);
    auto size = canvas.bitmap_size_for_canvas();
    *out_context = {
        .mode = CanvasContextMode::None,
        .host = &canvas,
        .context = {},
        .width = size.width(),
        .height = size.height(),
    };
    canvas.context().visit(
        [&](GC::Ref<HTML::CanvasRenderingContext2D> const& context) {
            out_context->mode = CanvasContextMode::TwoD;
            out_context->context = context.ptr();
        },
        [&](GC::Ref<HTML::ImageBitmapRenderingContext> const& context) {
            out_context->mode = CanvasContextMode::BitmapRenderer;
            out_context->context = context.ptr();
        },
        [&](GC::Ref<WebGL::WebGLRenderingContext> const& context) {
            out_context->mode = CanvasContextMode::WebGL;
            out_context->context = context.ptr();
        },
        [&](GC::Ref<WebGL::WebGL2RenderingContext> const& context) {
            out_context->mode = CanvasContextMode::WebGL2;
            out_context->context = context.ptr();
        },
        [&](Empty) {
            if (canvas.is_placeholder())
                out_context->mode = CanvasContextMode::Placeholder;
        });
}

void web_html_canvas_element_set_context(Web::DOM::Node* node, CanvasContextMode mode, Web::Bindings::RustInterfaceCell* context)
{
    using namespace Web;
    auto& canvas = static_cast<HTML::HTMLCanvasElement&>(*node);
    switch (mode) {
    case CanvasContextMode::TwoD:
        canvas.set_context(GC::Ref { static_cast<HTML::CanvasRenderingContext2D&>(*context) });
        return;
    case CanvasContextMode::BitmapRenderer:
        canvas.set_context(GC::Ref { static_cast<HTML::ImageBitmapRenderingContext&>(*context) });
        return;
    case CanvasContextMode::WebGL:
        canvas.set_context(GC::Ref { static_cast<WebGL::WebGLRenderingContext&>(*context) });
        return;
    case CanvasContextMode::WebGL2:
        canvas.set_context(GC::Ref { static_cast<WebGL::WebGL2RenderingContext&>(*context) });
        return;
    case CanvasContextMode::None:
    case CanvasContextMode::Placeholder:
        break;
    }
    VERIFY_NOT_REACHED();
}

bool web_html_canvas_element_become_placeholder(Web::DOM::Node* node, u32* out_width, u32* out_height, PlaceholderLink* out_link)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    *out_width = canvas.width();
    *out_height = canvas.height();
    return canvas.become_placeholder(out_link->canvas_id, out_link->secret);
}
