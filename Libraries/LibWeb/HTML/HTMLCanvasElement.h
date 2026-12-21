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
    Gfx::DecodedImageFrame const* bitmap_renderer_frame() const;

    // The bitmap of the canvas in the color space of its context, with that color space.
    Optional<Gfx::DecodedImageFrame> get_frame_from_surface();
    bool is_origin_clean() const;
    // The last frame that the OffscreenCanvas of a placeholder canvas element committed, if it has the size.
    Optional<Gfx::DecodedImageFrame> placeholder_frame(Gfx::IntSize);
    bool placeholder_frame_is_origin_clean() const { return m_placeholder_frame_is_origin_clean; }

    WebIDL::UnsignedLong width() const;
    WebIDL::UnsignedLong height() const;

    bool is_placeholder() const { return context_mode() == ContextMode::Placeholder; }

    // Links the canvas element, whose canvas context mode is placeholder, to a new canvas in the Compositor that its
    // OffscreenCanvas commits frames to, if its page has a Compositor. Returns whether it did, and writes the id of that
    // canvas and the secret that commits to it.
    bool link_placeholder(u64& out_canvas_id, u64& out_secret);
    WEB_API static void placeholder_frame_committed(Compositing::CanvasId, Gfx::IntSize, bool origin_clean);
    virtual void attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    GC::Ref<MediaCapture::MediaStream> capture_stream(Optional<double> frame_request_rate);

    void prepare_for_compositing();
    bool has_unpresented_content() const { return m_canvas_content_dirty; }
    void notify_compositor_backing_storage_lost();
    void set_canvas_content_dirty();
    // Presents what the context drew, whether the canvas has a box or not.
    void present_context();
    // Sends what a WebGL context drew to the Compositor. Returns whether the canvas has one.
    bool flush_webgl_commands();

    Optional<Compositing::CanvasId> canvas_id() const;
    Compositor::CompositorConnection* canvas_compositor() const;

    Optional<Gfx::IntSize> canvas_surface_content_size() const;

    void ensure_backing_storage();

private:
    explicit HTMLCanvasElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;

    void did_commit_placeholder_frame(Gfx::IntSize, bool origin_clean);

    Optional<u64> m_canvas_connection_serial;
    bool m_canvas_content_dirty { false };

    void notify_capture_sources_about_changed_content();
    // What each captureStream() that still has a live track captures.
    Vector<NonnullRefPtr<MediaCapture::CanvasCaptureSource>> m_capture_sources;

    Optional<Compositing::CanvasId> m_placeholder_canvas_id;
    bool m_placeholder_frame_is_origin_clean { true };
};

}
