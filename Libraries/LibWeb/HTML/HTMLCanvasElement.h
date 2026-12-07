/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibGC/Function.h>
#include <LibGfx/Forward.h>
#include <LibWeb/HTML/Canvas/CanvasHost.h>
#include <LibWeb/HTML/Canvas/CanvasSettings.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/canvas.html#convert-rendering-context-options
using RenderingContextSettings = Variant<CanvasRenderingContext2DSettings, Bindings::ImageBitmapRenderingContextSettings, WebGL::ContextAttributes, Empty>;

// NB: The settings that the Rust bindings convert the options of getContext() to, in
//     Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs.
struct RenderingContextSettingsFromRust;
RenderingContextSettings rendering_context_settings_from_rust(RenderingContextSettingsFromRust const&);

class HTMLCanvasElement final
    : public HTMLElement
    , public CanvasHost {
    WEB_WRAPPABLE(HTMLCanvasElement, HTMLElement);

public:
    using RenderingContext = Variant<GC::Ref<CanvasRenderingContext2D>, GC::Ref<WebGL::WebGLRenderingContext>, GC::Ref<WebGL::WebGL2RenderingContext>, GC::Ref<ImageBitmapRenderingContext>, Empty>;

    virtual ~HTMLCanvasElement() override;

    // ^CanvasHost
    virtual Gfx::IntSize bitmap_size_for_canvas() const override;
    virtual Canvas2DContextBase* canvas_2d_context() const override;
    virtual WebGL::WebGLRenderingContextBase* canvas_webgl_context() const override;
    virtual ImageBitmapRenderingContext* canvas_bitmap_renderer_context() const override;
    virtual Page& canvas_page() override;
    virtual DOM::EventTarget& canvas_event_target() override { return *this; }
    virtual EnvironmentSettingsObject& canvas_relevant_settings_object() const override;
    virtual GC::Ptr<Bindings::Wrappable> canvas_relevant_global_impl() const override;
    virtual void did_change_canvas_content() override;
    virtual void did_create_canvas_backing_storage() override;
    virtual CSS::FontComputer& canvas_font_computer() override;
    virtual CSS::ComputationContext canvas_font_computation_context() override;
    virtual CSS::ColorResolutionStyle canvas_color_resolution_style() override;
    virtual CSSPixelRect canvas_viewport_rect() const override;
    virtual Optional<Gfx::DecodedImageFrame> get_srgb_frame_from_surface() override;
    virtual bool is_origin_clean() const override;

    WebIDL::ExceptionOr<RenderingContext> get_context(Utf16View type, RenderingContextSettings const&);
    enum class HasOrCreatedContext {
        No,
        Yes,
    };
    HasOrCreatedContext create_2d_context(CanvasRenderingContext2DSettings);
    RenderingContext const& context() const { return m_context; }

    WebIDL::UnsignedLong width() const;
    WebIDL::UnsignedLong height() const;

    WebIDL::ExceptionOr<void> set_width(WebIDL::UnsignedLong);
    WebIDL::ExceptionOr<void> set_height(WebIDL::UnsignedLong);

    bool is_placeholder() const { return m_is_placeholder; }

    WebIDL::ExceptionOr<GC::Ref<OffscreenCanvas>> transfer_control_to_offscreen();
    WEB_API static void placeholder_frame_committed(Compositing::CanvasId, Gfx::IntSize, bool origin_clean);
    virtual void attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    WebIDL::ExceptionOr<Utf16String> to_data_url(Utf16View type, Optional<double> quality);
    WebIDL::ExceptionOr<void> to_blob(GC::Ref<WebIDL::CallbackType> callback, Utf16View type, Optional<double> quality);

    WebIDL::ExceptionOr<GC::Ref<MediaCapture::MediaStream>> capture_stream(Optional<double> frame_request_rate);

    void prepare_for_compositing();
    bool has_unpresented_content() const { return m_canvas_content_dirty; }
    void notify_compositor_backing_storage_lost();
    void set_canvas_content_dirty();
    GC::Ptr<HTML::CanvasRenderingContext2D> canvas_rendering_context_2d() const
    {
        if (auto const* context = m_context.get_pointer<GC::Ref<HTML::CanvasRenderingContext2D>>())
            return *context;
        return nullptr;
    }

    Optional<Compositing::CanvasId> canvas_id() const;

    Optional<Gfx::IntSize> canvas_surface_content_size() const;

    void ensure_backing_storage();

private:
    explicit HTMLCanvasElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;
    virtual void visit_edges(Cell::Visitor&) override;

    template<typename ContextType>
    HasOrCreatedContext create_webgl_context(WebGL::ContextAttributes const&);
    HasOrCreatedContext create_bitmap_renderer_context(bool alpha);
    WebIDL::ExceptionOr<void> throw_if_control_transferred_to_offscreen() const;
    void reset_context_to_default_state();
    void notify_context_about_canvas_size_change();
    void did_commit_placeholder_frame(Gfx::IntSize, bool origin_clean);

    Variant<GC::Ref<HTML::CanvasRenderingContext2D>, GC::Ref<WebGL::WebGLRenderingContext>, GC::Ref<WebGL::WebGL2RenderingContext>, GC::Ref<ImageBitmapRenderingContext>, Empty> m_context;
    bool m_canvas_content_dirty { false };

    void notify_capture_sources_about_changed_content();
    // What each captureStream() that still has a live track captures.
    Vector<NonnullRefPtr<MediaCapture::CanvasCaptureSource>> m_capture_sources;

    bool m_is_placeholder { false };
    Optional<Compositing::CanvasId> m_placeholder_canvas_id;
    bool m_placeholder_frame_is_origin_clean { true };
};

}
