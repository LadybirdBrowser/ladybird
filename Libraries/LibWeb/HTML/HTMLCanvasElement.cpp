/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/Checked.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImage.h>
#include <LibWeb/Bindings/CanvasRenderingContext2DSettings.h>
#include <LibWeb/Bindings/ImageBitmapRenderingContextSettings.h>
#include <LibWeb/Bindings/WebGLRenderingContextBase.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/DisplayStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/HTML/Canvas/SerializeBitmap.h>
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/OffscreenCanvas.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/MediaCapture/CanvasCaptureMediaStreamTrack.h>
#include <LibWeb/MediaCapture/MediaStream.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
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

HTMLCanvasElement::HasOrCreatedContext HTMLCanvasElement::create_2d_context(CanvasRenderingContext2DSettings context_attributes)
{
    if (!m_context.has<Empty>())
        return m_context.has<GC::Ref<CanvasRenderingContext2D>>() ? HasOrCreatedContext::Yes : HasOrCreatedContext::No;

    VERIFY(!m_is_placeholder);
    m_context = CanvasRenderingContext2D::create(*this, context_attributes);
    return HasOrCreatedContext::Yes;
}

HTMLCanvasElement::HasOrCreatedContext HTMLCanvasElement::create_bitmap_renderer_context(bool alpha)
{
    if (!m_context.has<Empty>())
        return m_context.has<GC::Ref<ImageBitmapRenderingContext>>() ? HasOrCreatedContext::Yes : HasOrCreatedContext::No;

    VERIFY(!m_is_placeholder);
    m_context = ImageBitmapRenderingContext::create(*this, alpha);
    Painting::push_canvas_paint_facts(*this);
    return HasOrCreatedContext::Yes;
}

WebIDL::ExceptionOr<void> HTMLCanvasElement::throw_if_control_transferred_to_offscreen() const
{
    if (!m_is_placeholder)
        return {};

    return WebIDL::InvalidStateError::create("Canvas has transferred control to an OffscreenCanvas"_utf16);
}

template<typename ContextType>
HTMLCanvasElement::HasOrCreatedContext HTMLCanvasElement::create_webgl_context(WebGL::ContextAttributes const& context_attributes)
{
    if (!m_context.has<Empty>())
        return m_context.has<GC::Ref<ContextType>>() ? HasOrCreatedContext::Yes : HasOrCreatedContext::No;

    auto maybe_context = ContextType::create(*this, context_attributes);
    if (!maybe_context)
        return HasOrCreatedContext::No;

    VERIFY(!m_is_placeholder);
    m_context = GC::Ref<ContextType>(*maybe_context);
    return HasOrCreatedContext::Yes;
}

// NB: This has the layout of RenderingContextSettings in Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
struct RenderingContextSettingsFromRust {
    enum class Kind : u8 {
        Null,
        CanvasRenderingContext2DSettings,
        ImageBitmapRenderingContextSettings,
        WebGLContextAttributes,
    };

    Kind kind;
    bool alpha;
    bool desynchronized;
    u8 color_space;
    u8 color_type;
    bool will_read_frequently;
    WebGL::ContextAttributes context_attributes;
};

static RenderingContextSettings rendering_context_settings_from_rust(RenderingContextSettingsFromRust const& settings)
{
    switch (settings.kind) {
    case RenderingContextSettingsFromRust::Kind::Null:
        return Empty {};
    case RenderingContextSettingsFromRust::Kind::CanvasRenderingContext2DSettings:
        return CanvasRenderingContext2DSettings {
            .alpha = settings.alpha,
            .color_space = static_cast<Bindings::PredefinedColorSpace>(settings.color_space),
            .color_type = static_cast<Bindings::CanvasColorType>(settings.color_type),
            .desynchronized = settings.desynchronized,
            .will_read_frequently = settings.will_read_frequently,
        };
    case RenderingContextSettingsFromRust::Kind::ImageBitmapRenderingContextSettings:
        return Bindings::ImageBitmapRenderingContextSettings { .alpha = settings.alpha };
    case RenderingContextSettingsFromRust::Kind::WebGLContextAttributes:
        return settings.context_attributes;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-getcontext
WebIDL::ExceptionOr<HTMLCanvasElement::RenderingContext> HTMLCanvasElement::get_context(Utf16View type, RenderingContextSettings const& settings)
{
    // NB: The Rust bindings treat "experimental-webgl" as "webgl", and run step 1.
    // 1. Let settings be the result of converting rendering context options given contextId and options.

    // 2. Run the steps in the cell of the following table whose column header matches this's context mode and whose
    //    row header matches contextId:
    // NB: See the spec for the full table.
    TRY(throw_if_control_transferred_to_offscreen());

    if (type == u"2d"sv) {
        if (create_2d_context(settings.get<CanvasRenderingContext2DSettings>()) == HasOrCreatedContext::Yes)
            return m_context.get<GC::Ref<HTML::CanvasRenderingContext2D>>();

        return Empty {};
    }

    if (type == u"webgl"sv) {
        if (create_webgl_context<WebGL::WebGLRenderingContext>(settings.get<WebGL::ContextAttributes>()) == HasOrCreatedContext::Yes)
            return m_context.get<GC::Ref<WebGL::WebGLRenderingContext>>();

        return Empty {};
    }

    if (type == u"webgl2"sv) {
        if (create_webgl_context<WebGL::WebGL2RenderingContext>(settings.get<WebGL::ContextAttributes>()) == HasOrCreatedContext::Yes)
            return m_context.get<GC::Ref<WebGL::WebGL2RenderingContext>>();

        return Empty {};
    }

    if (type == u"bitmaprenderer"sv) {
        if (create_bitmap_renderer_context(settings.get<Bindings::ImageBitmapRenderingContextSettings>().alpha) == HasOrCreatedContext::Yes)
            return m_context.get<GC::Ref<ImageBitmapRenderingContext>>();

        return Empty {};
    }

    return Empty {};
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

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-todataurl
WebIDL::ExceptionOr<Utf16String> HTMLCanvasElement::to_data_url(Utf16View type, Optional<double> quality)
{
    // 1. If this canvas element's bitmap's origin-clean flag is set to false, then throw a "SecurityError" DOMException.
    if (!is_origin_clean())
        return WebIDL::SecurityError::create("Canvas is not origin-clean"_utf16);

    // 2. If this canvas element's bitmap has no pixels (i.e. either its horizontal dimension or its vertical dimension is zero),
    //    then return the string "data:,". (This is the shortest data: URL; it represents the empty string in a text/plain resource.)
    auto bitmap = get_frame_for_serialization(type);
    if (!is_origin_clean())
        return WebIDL::SecurityError::create("Canvas is not origin-clean"_utf16);
    if (!bitmap.has_value())
        return "data:,"_utf16;

    // 3. Let file be a serialization of this canvas element's bitmap as a file, passing type and quality if given.
    auto file = serialize_bitmap(*bitmap, type, quality);

    // 4. If file is null, then return "data:,".
    if (file.is_error()) {
        dbgln("HTMLCanvasElement: Failed to encode canvas bitmap to {}: {}", type, file.error());
        return "data:,"_utf16;
    }

    // 5. Return a data: URL representing file. [RFC2397]
    auto base64_encoded_or_error = encode_base64(file.value().buffer);
    if (base64_encoded_or_error.is_error()) {
        return "data:,"_utf16;
    }
    auto mime_type = serialized_bitmap_mime_type_to_byte_string(file.value().mime_type);
    return utf16_string_from_url_ascii(URL::create_with_data(mime_type, base64_encoded_or_error.release_value(), true).to_string());
}

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-toblob
WebIDL::ExceptionOr<void> HTMLCanvasElement::to_blob(GC::Ref<WebIDL::CallbackType> callback, Utf16View type, Optional<double> quality)
{
    // 1. If this canvas element's bitmap's origin-clean flag is set to false, then throw a "SecurityError" DOMException.
    if (!is_origin_clean())
        return WebIDL::SecurityError::create("Canvas is not origin-clean"_utf16);

    // 2. Let result be null.
    // 3. If this canvas element's bitmap has pixels (i.e., neither its horizontal dimension nor its vertical dimension is zero),
    //    then set result to a copy of this canvas element's bitmap.
    auto bitmap_result = get_frame_for_serialization(type);
    if (!is_origin_clean())
        return WebIDL::SecurityError::create("Canvas is not origin-clean"_utf16);

    // 4. Run these steps in parallel:
    auto type_string = Utf16String::from_utf16(type);
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(heap(), GC::captures(*this, callback, bitmap_result, move(type_string), quality), [](auto& self, auto& callback, auto& bitmap_result, auto& type, auto& quality) {
        // 1. If result is non-null, then set result to a serialization of result as a file with type and quality if given.
        Optional<SerializeBitmapResult> file_result;
        if (bitmap_result.has_value()) {
            if (auto result = serialize_bitmap(*bitmap_result, type, quality); !result.is_error())
                file_result = result.release_value();
        }

        // 2. Queue an element task on the canvas blob serialization task source given the canvas element to run these steps:
        self.queue_an_element_task(Task::Source::CanvasBlobSerializationTask, GC::create_function(self.heap(), GC::captures(callback, move(file_result)), [](auto& callback, auto& file_result) {
            // 1. If result is non-null, then set result to a new Blob object, created in the relevant realm of this canvas element, representing result. [FILEAPI]
            GC::Ptr<FileAPI::Blob> blob_result;
            if (file_result.has_value())
                blob_result = FileAPI::Blob::create(file_result->buffer, Utf16String::from_utf16(serialized_bitmap_mime_type_to_utf16_view(file_result->mime_type)));

            // 2. Invoke callback with « result » and "report".
            WebIDL::web_webidl_invoke_callback_with_rust_interface_object_and_report(*callback, to_underlying(FileAPI::Blob::s_interface_name), blob_result.ptr());
        }));
    }));
    return {};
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

void HTMLCanvasElement::notify_compositor_backing_storage_lost()
{
    if (auto context_2d = canvas_rendering_context_2d())
        context_2d->notify_backing_storage_lost();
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

// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-transfercontroltooffscreen
WebIDL::ExceptionOr<GC::Ref<OffscreenCanvas>> HTMLCanvasElement::transfer_control_to_offscreen()
{
    // 1. If this canvas element's context mode is not set to none, throw an "InvalidStateError" DOMException.
    if (m_is_placeholder || !m_context.has<Empty>())
        return WebIDL::InvalidStateError::create("Canvas already has a rendering context"_utf16);

    // NB: The placeholder canvas element of offscreenCanvas is linked to it through a canvas in the Compositor, which
    //     is allocated first so that offscreenCanvas is created with the link.
    Optional<Compositor::PlaceholderCanvasLink> placeholder_link;
    if (document().page().has_compositor_host()) {
        placeholder_link = document().page().compositor_host().allocate_placeholder_canvas();
        if (placeholder_link.has_value()) {
            m_placeholder_canvas_id = placeholder_link->canvas_id;
            placeholder_canvas_elements().set(placeholder_link->canvas_id, unique_id());
        }
    }

    // 2. Let offscreenCanvas be a new OffscreenCanvas object with its width and height equal to the values of the
    //    width and height content attributes of this canvas element.
    // 3. Set the placeholder canvas element of offscreenCanvas to a weak reference to this canvas element.
    auto offscreen_canvas = OffscreenCanvas::create(width(), height(), placeholder_link);

    // 4. Set this canvas element's context mode to placeholder.
    m_is_placeholder = true;

    // FIXME: 5. Set offscreenCanvas's inherited language and direction to the language and direction of this canvas element.

    // 6. Return offscreenCanvas.
    return offscreen_canvas;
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

// The steps of the members of HTMLCanvasElement that the Rust bindings implement, in
// Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
FlatPtr web_html_canvas_element_to_data_url(Web::DOM::RustFFI::HookException*, Web::DOM::Node*, FlatPtr type, bool has_quality, double quality);
bool web_html_canvas_element_to_blob(Web::DOM::RustFFI::HookException*, Web::DOM::Node*, Web::WebIDL::CallbackType*, FlatPtr type, bool has_quality, double quality);
}

FlatPtr web_html_canvas_element_to_data_url(Web::DOM::RustFFI::HookException* exception, Web::DOM::Node* node, FlatPtr type, bool has_quality, double quality)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    auto result = canvas.to_data_url(Utf16String::from_raw(type), has_quality ? quality : Optional<double> {});
    if (!Web::DOM::completed_normally(*exception, result))
        return 0;
    return result.release_value().into_raw();
}

bool web_html_canvas_element_to_blob(Web::DOM::RustFFI::HookException* exception, Web::DOM::Node* node, Web::WebIDL::CallbackType* callback, FlatPtr type, bool has_quality, double quality)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    return Web::DOM::completed_normally(*exception, canvas.to_blob(*callback, Utf16String::from_raw(type), has_quality ? quality : Optional<double> {}));
}

// The steps of getContext() after the conversion of its options, which the Rust bindings run, in
// Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs. Writes the context, or null for none.
extern "C" bool web_html_canvas_element_get_context(Web::DOM::RustFFI::HookException*, Web::DOM::Node*, FlatPtr type, Web::HTML::RenderingContextSettingsFromRust const*, void** context);

bool web_html_canvas_element_get_context(Web::DOM::RustFFI::HookException* exception, Web::DOM::Node* node, FlatPtr type, Web::HTML::RenderingContextSettingsFromRust const* settings, void** context)
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    auto result = canvas.get_context(Utf16String::from_raw(type), Web::HTML::rendering_context_settings_from_rust(*settings));
    if (!Web::DOM::completed_normally(*exception, result))
        return false;
    *context = result.value().visit(
        [](Empty) -> void* { return nullptr; },
        [](auto const& context) -> void* { return static_cast<Web::Bindings::RustInterfaceCell*>(context.ptr()); });
    return true;
}
