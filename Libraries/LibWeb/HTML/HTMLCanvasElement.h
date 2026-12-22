/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibGC/Function.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/WebIDL/Types.h>

// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
Gfx::DecodedImageFrame const* web_html_canvas_element_bitmap_renderer_frame(Web::DOM::Node const*);
bool web_html_canvas_element_is_origin_clean(Web::DOM::Node const*);
void web_html_canvas_element_prepare_for_compositing(Web::DOM::Node*);
void web_html_canvas_element_present(Web::DOM::Node*);
bool web_html_canvas_element_has_unpresented_content(Web::DOM::Node const*);
bool web_html_canvas_element_flush_webgl_commands(Web::DOM::Node*);
void web_html_canvas_element_ensure_backing_storage(Web::DOM::Node*);
void web_html_canvas_element_notify_backing_storage_lost(Web::DOM::Node*);
}

namespace Web::HTML {

class HTMLCanvasElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLCanvasElement, HTMLElement);

public:
    virtual ~HTMLCanvasElement() override;

    Gfx::IntSize bitmap_size_for_canvas() const;
    void did_change_canvas_content();
    void did_create_canvas_backing_storage();
    CSS::FontComputer& canvas_font_computer();
    CSS::ComputationContext canvas_font_computation_context();
    CSS::ColorResolutionStyle canvas_color_resolution_style();
    CSSPixelRect canvas_viewport_rect() const;

    // https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
    using ContextMode = DOM::RustFFI::CanvasContextMode;
    ContextMode context_mode() const { return DOM::RustFFI::rust_html_canvas_context_mode(this); }

    // The valid output bitmap of an ImageBitmapRenderingContext, which stays valid until the output bitmap changes, or
    // null if the canvas has none.
    Gfx::DecodedImageFrame const* bitmap_renderer_frame() const { return web_html_canvas_element_bitmap_renderer_frame(this); }

    // The bitmap of the canvas in the color space of its context, with that color space.
    Optional<Gfx::DecodedImageFrame> get_frame_from_surface();
    bool is_origin_clean() const { return web_html_canvas_element_is_origin_clean(this); }

    WebIDL::UnsignedLong width() const { return DOM::RustFFI::rust_html_canvas_width(this); }
    WebIDL::UnsignedLong height() const { return DOM::RustFFI::rust_html_canvas_height(this); }

    bool is_placeholder() const { return context_mode() == ContextMode::Placeholder; }

    WEB_API static void placeholder_frame_committed(Compositing::CanvasId, Gfx::IntSize, bool origin_clean);
    virtual void attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    GC::Ref<MediaCapture::MediaStream> capture_stream(Optional<double> frame_request_rate);

    void prepare_for_compositing() { web_html_canvas_element_prepare_for_compositing(this); }
    bool has_unpresented_content() const { return web_html_canvas_element_has_unpresented_content(this); }
    void notify_compositor_backing_storage_lost() { web_html_canvas_element_notify_backing_storage_lost(this); }
    // Presents what the context drew, whether the canvas has a box or not.
    void present_context() { web_html_canvas_element_present(this); }
    // Sends what a WebGL context drew to the Compositor. Returns whether the canvas has one.
    bool flush_webgl_commands() { return web_html_canvas_element_flush_webgl_commands(this); }

    Optional<Compositing::CanvasId> canvas_id() const;
    Compositor::CompositorConnection* canvas_compositor() const;

    Optional<Gfx::IntSize> canvas_surface_content_size() const;

    void ensure_backing_storage() { web_html_canvas_element_ensure_backing_storage(this); }

private:
    explicit HTMLCanvasElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;

    void did_commit_placeholder_frame(Gfx::IntSize);

    Optional<u64> m_canvas_connection_serial;

    void notify_capture_sources_about_changed_content();
    // What each captureStream() that still has a live track captures.
    Vector<NonnullRefPtr<MediaCapture::CanvasCaptureSource>> m_capture_sources;
};

}
