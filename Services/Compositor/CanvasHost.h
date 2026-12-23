/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCompositing/DisplayList/DisplayListResources.h>

#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <Compositor/BitmapExport.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/DrawnResources.h>
#include <Compositor/Forward.h>
#include <Compositor/OpenGLContext.h>
#include <Compositor/SkiaPainter.h>
#include <Compositor/VideoFrameView.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibCompositing/Forward.h>
#include <LibCompositing/Types.h>
#include <LibCompositing/WebGL/Types.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/Forward.h>
#include <LibMedia/VideoSinkHandle.h>

class SkImage;

template<typename T>
class sk_sp;

namespace Compositor {

sk_sp<SkImage> image_of_canvas_image_frame(Gfx::DecodedImageFrame const&, RefPtr<Gfx::SkiaBackendContext> const&);

// The fonts and the image frames that commands of 2D canvases name, as they were when the commands arrived.
struct Canvas2DResources {
    AK_ALLOC_WITH_KMALLOC;

    HashMap<u64, NonnullRefPtr<Gfx::Font const>> fonts;
    HashMap<u64, NonnullRefPtr<Compositing::RegisteredImageFrame const>> image_frames;
};

class CanvasHost {
public:
    CanvasHost(RefPtr<Gfx::SkiaBackendContext>, Compositing::RegisteredImageFrames const&);
    ~CanvasHost();

    bool create_webgl_context(Compositing::CanvasId, OpenGLContext::WebGLVersion, OpenGLContext::DrawingBufferOptions, Gfx::IntSize);
    void destroy_webgl_context(Compositing::CanvasId);

    [[nodiscard]] bool describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription> const&, Compositing::RegisteredTypefaces const&);
    NonnullOwnPtr<Canvas2DResources> keep_canvas_2d_resources(ReadonlySpan<u64> font_ids, ReadonlySpan<u64> image_frame_ids, size_t* image_frame_sizes) const;
    void set_canvas_2d_resources(Canvas2DResources const* resources) { m_canvas_2d_resources = resources; }
    // The painter draws with the resources that are set when it does, and this host has to outlive it.
    NonnullOwnPtr<SkiaPainter> create_2d_painter(Gfx::PaintingSurface&);
    // Whether 2D canvases drew video frames on the GPU since the last call that they had not drawn before.
    bool took_up_video_frame_on_gpu() { return exchange(m_took_up_video_frame_on_gpu, false); }
    void write_image_frame(Gfx::PaintingSurface&, Compositing::ImageFrameResourceId, Gfx::IntPoint) const;

    OpenGLContext& webgl_context(Compositing::CanvasId);
    Optional<Gfx::IntSize> webgl_drawing_buffer_size(Compositing::CanvasId);
    RustFFI::PresentOutcome present_webgl_context(Compositing::CanvasId, bool preserve_drawing_buffer, bool show_presented_frame, RustFFI::FfiCanvasSurface& shown_surface);
    Optional<Gfx::IntSize> read_back_webgl_drawing_buffer(Compositing::CanvasId, bool from_presented_frame, Gfx::IntRect, Bytes pixels);
    RustFFI::FfiImageConversionOutcome convert_image_for_webgl_upload(RustFFI::FfiImageSource, Gfx::ExportFormat, int export_flags, Gfx::BitmapExportResult& out_pixels) const;
    void forget_video_sink(Media::VideoSinkHandle);

    // Unpremultiplied pixels are RGBA8888 and premultiplied ones BGRA8888, in the color space. Those to write are
    // unpremultiplied.
    static void write_pixels_into(Gfx::PaintingSurface&, ReadonlySpan<u32> pixels, Gfx::IntPoint, Gfx::IntSize, Gfx::ColorSpace const&);
    static Optional<Gfx::IntSize> read_back_surface_into(Gfx::PaintingSurface&, Gfx::IntRect, Gfx::AlphaType, Gfx::ColorSpace const&, Bytes pixels);
    // The pixels come back premultiplied, in sRGB, as BGRA8888 rows of the frame's width.
    static Optional<Gfx::IntSize> read_image_frame_into(Gfx::DecodedImageFrame const&, Bytes pixels);

private:
    sk_sp<SkImage> held_video_frame_image(Media::VideoSinkHandle, LadybirdMediaRustVideoFrame const*, RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context_of_canvas, Gfx::IntSize& picture_size);

    class Canvas2DPainterResources final : public PainterResources {
    public:
        Canvas2DPainterResources(CanvasHost& host, RefPtr<Gfx::SkiaBackendContext> skia_backend_context)
            : m_host(host)
            , m_skia_backend_context(move(skia_backend_context))
        {
        }

        RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context() const override { return m_skia_backend_context; }
        Gfx::Font const* font(Compositing::FontResourceId) const override;
        Compositing::RegisteredImageFrame const* image_frame(Compositing::ImageFrameResourceId) const override;
        sk_sp<SkImage> image_of_image_frame(Compositing::RegisteredImageFrame const&, Compositing::ImageFrameResourceId) const override;
        sk_sp<SkImage> image_of_canvas(Gfx::PaintingSurface const&) const override;
        sk_sp<SkImage> image_of_video_frame(Media::VideoSinkHandle, LadybirdMediaRustVideoFrame const*, Gfx::IntSize& picture_size) const override;

    private:
        CanvasHost& m_host;
        RefPtr<Gfx::SkiaBackendContext> m_skia_backend_context;
    };

    RefPtr<Gfx::SkiaBackendContext> m_skia_backend_context;
    Canvas2DPainterResources m_painter_resources_on_gpu { *this, m_skia_backend_context };
    Canvas2DPainterResources m_painter_resources_in_memory { *this, nullptr };
    Compositing::RegisteredImageFrames const& m_registered_image_frames;
    HashMap<Compositing::CanvasId, NonnullOwnPtr<OpenGLContext>> m_webgl_contexts;
    DrawnFonts m_described_canvas_2d_fonts;
    Canvas2DResources const* m_canvas_2d_resources { nullptr };

    struct VideoFrameImage;
    HashMap<Media::VideoSinkHandle, NonnullOwnPtr<VideoFrameImage>> m_video_frame_images;
    bool m_took_up_video_frame_on_gpu { false };
};

}
