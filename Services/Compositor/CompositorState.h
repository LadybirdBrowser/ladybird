/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/DistinctNumeric.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <Compositor/AnimatedImage.h>
#include <Compositor/CanvasSurfaceRegistry.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/ContextRasterTargets.h>
#include <Compositor/Direct3DCompletionFence.h>
#include <Compositor/Forward.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/SkiaPainter.h>
#include <Compositor/VSyncScheduler.h>
#include <Compositor/VideoPresentationClient.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/Forward.h>
#include <LibCompositing/Types.h>
#include <LibCore/Forward.h>
#include <LibGfx/Point.h>
#include <LibGfx/Rect.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibGfx/SharedImage.h>
#include <LibGfx/Size.h>
#include <LibIPC/RawMessage.h>
#include <LibMedia/VideoSinkHandle.h>

#ifdef AK_OS_MACOS
#    include <AK/Array.h>
#    include <AK/Time.h>
#    include <LibGfx/MetalContext.h>
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <AK/Array.h>
#    include <AK/Time.h>
#    include <LibGfx/LinuxDmaBufHandle.h>
#    include <LibGfx/VulkanImage.h>
#endif

namespace Compositor {

RustFFI::FfiColorSpace ffi_color_space_of(Gfx::ColorSpace const&);

AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, WebContentClientId);
AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, PresentationId);

#ifdef AK_OS_MACOS
// The decoder hands out a few surfaces again and again, and a texture over a surface is costly to make.
struct VideoSurfaceTextures {
    u32 pixel_format { 0 };
    Gfx::IntSize size;
    u64 sender_id { 0 };
    Array<OwnPtr<Gfx::MetalTexture>, 2> planes;
    MonotonicTime last_used { MonotonicTime::now_coarse() };
};
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
// The cache and each texture that the renderer reads them through hold them.
class VideoSurfacePlaneImages : public RefCounted<VideoSurfacePlaneImages> {
public:
    explicit VideoSurfacePlaneImages(Gfx::VulkanContext const& context)
        : m_context(context)
    {
    }
    ~VideoSurfacePlaneImages();

    Array<Gfx::ImportedDmaBufImage, 2> planes;

private:
    Gfx::VulkanContext const& m_context;
};

// Images that could not be made are not tried again for the same layout.
struct VideoSurfaceTextures {
    u32 drm_format { 0 };
    u64 modifier { 0 };
    Gfx::IntSize size;
    u64 sender_id { 0 };
    Array<Gfx::LinuxDmaBufPlane, 2> plane_layouts;
    RefPtr<VideoSurfacePlaneImages> images;
    MonotonicTime last_used { MonotonicTime::now_coarse() };
};
#endif

class CompositorState final : public RefCounted<CompositorState> {
public:
    static NonnullRefPtr<CompositorState> create(RefPtr<Gfx::SkiaBackendContext>, RustFFI::RendererGpuDevice const*, bool scrollbars_always_shown = false);
    ~CompositorState();

    using ContextOwnerCheckResult = RustFFI::ContextOwnerCheckResult;

    // Each root context presents to the presentation it is bound to. Unbound contexts keep rendering, but publish nothing.
    PresentationId register_presentation(ConnectionFromPresentation&, RustFFI::FfiPresentationCapabilities const&);
    void unregister_presentation(ConnectionFromPresentation&);
    ConnectionFromPresentation* presentation_for_context(Web::CompositorContextId) const;
    WebContentClientId register_web_content_client(ConnectionFromWebContent&);
    ContextOwnerCheckResult check_context_owner(Web::CompositorContextId, WebContentClientId);
    void destroy_contexts_for_web_content_client(ConnectionFromWebContent&);

    RefPtr<Gfx::SkiaBackendContext> skia_backend_context() const { return m_skia_backend_context; }
    CanvasSurfaceRegistry& canvas_surface_registry() { return m_canvas_surface_registry; }

#ifdef USE_VULKAN_DMABUF_IMAGES
    // Called once if the renderer cannot import a video surface, so decoders give their frames in memory.
    Function<void()> on_video_surface_cannot_be_imported;
#endif

    void create_context(Web::CompositorContextId, Optional<u64> page_id, ConnectionFromWebContent&);
    void destroy_context(Web::CompositorContextId);

    [[nodiscard]] bool describe_display_list_fonts(Web::CompositorContextId, ReadonlySpan<Compositing::DisplayListFontDescription>, Compositing::RegisteredTypefaces const&);
    // The fonts and image frames that the display list of the next rasterization under the token draws, and the bitmap
    // it is rasterized into. Answers false for a token in use, for more rasterizations than a client can have
    // in flight, or for resources that a rasterization does not stage.
    bool stage_rasterization(ConnectionFromWebContent&, u64 token, ReadonlySpan<Compositing::DisplayListFontDescription>, ReadonlySpan<Compositing::ImageFrameResourceId>, Compositing::RegisteredTypefaces const&, Gfx::ShareableBitmap target_bitmap);
    void add_video_sink(ConnectionFromWebContent&, Media::VideoSinkHandle);
    // For a presentation channel that arrives after the sinks did, or that replaces the one their edges were on.
    void create_video_edges(ConnectionFromWebContent&);
    void remove_video_sink(ConnectionFromWebContent&, Media::VideoSinkHandle);
    void bring_video_sink_up_to_date(ConnectionFromWebContent&, Media::VideoSinkHandle, u64 token);
    void on_video_sink_ready(ConnectionFromWebContent&, Media::VideoSinkHandle, NonnullOwnPtr<VideoPresentationSink>);
    void apply_video_sink_effect(ConnectionFromWebContent&, Media::VideoSinkHandle, VideoSinkEffect);
    VideoPresentationHost const& video_presentation_host() const { return m_video_presentation_host; }
    void add_animated_image(ConnectionFromWebContent&, Compositing::ImageFrameResourceId, AnimatedImage::Description);
    void remove_animated_image(ConnectionFromWebContent&, Compositing::ImageFrameResourceId);
    void start_animated_image(ConnectionFromWebContent&, Compositing::ImageFrameResourceId);
    void stop_animated_image(ConnectionFromWebContent&, Compositing::ImageFrameResourceId);
    void animated_image_frames_decoded(ConnectionFromWebContent&, i64 session_id, Vector<NonnullRefPtr<Gfx::Bitmap>>);
    void animated_image_decode_failed(ConnectionFromWebContent&, i64 session_id);
    // The client's images lost the decoder their sessions were on. Each keeps the frame it shows.
    void animated_image_decoder_lost(ConnectionFromWebContent&);
    AnimatedImage const* animated_image(ConnectionFromWebContent&, Compositing::ImageFrameResourceId) const;
    // The messages of WebContent and of a presentation that the scroll and input logic takes undecoded.
    IPC::RawMessage::OutcomeInRust handle_message_from_web_content(WebContentClientId, IPC::RawMessage&);
    // Hands a message that is prepared on another thread over to that thread as it arrives, payload and all.
    void prepare_message_from_web_content(WebContentClientId, IPC::RawMessage&);
    // Whether the next message of the client can be handled yet: one prepared on another thread can once that is done.
    bool is_web_content_message_ready(WebContentClientId, i32 message_id) const;
    IPC::RawMessage::OutcomeInRust handle_message_from_presentation(PresentationId, IPC::RawMessage&);
    IPC::RawMessage::OutcomeInRust handle_message_from_control(IPC::RawMessage&);
    IPC::RawMessage::OutcomeInRust handle_message_from_render_clock(WebContentClientId, IPC::RawMessage&);
    void did_refresh_display(u64 display_id, MonotonicTime refresh_time, AK::Duration refresh_interval);
    void set_context_visibility(Web::CompositorContextId, Compositing::ContextVisibility);
    // A screenshot for the Browser of a context of the client, which names the context and area once it has handed over
    // their frames. The Browser is answered through on_screenshot_taken.
    void request_screenshot(Compositing::ScreenshotRequestId, ConnectionFromWebContent& client);
    // Has each process that owns a descendant of the context in another process paint it, along with whatever lies below
    // it, and tells the client once every one of them has handed over its frames, or gone away. Only a screenshot that
    // the Browser asked the client for, of a context the client owns, has them paint.
    void prepare_remote_descendants_for_screenshot(ConnectionFromWebContent& client, Compositing::ScreenshotRequestId, Web::CompositorContextId);
    void screenshot_frame_ready(ConnectionFromWebContent& client, Compositing::ScreenshotRequestId, Web::CompositorContextId, Gfx::IntSize, Gfx::IntPoint origin);
    void cancel_screenshot(Compositing::ScreenshotRequestId);
    void did_paint_contexts_for_screenshot(ConnectionFromWebContent& painter, u64 preparation_id);
    Function<void(Compositing::ScreenshotRequestId, Optional<Gfx::ShareableBitmap>)> on_screenshot_taken;
    Optional<Gfx::ShareableBitmap> take_frame_snapshot(Web::CompositorContextId);
    void presented_bitmap_ready_to_paint(Web::CompositorContextId, i32 bitmap_id);

    struct PlaceholderCanvasAllocation {
        Compositing::CanvasId canvas_id;
        u64 secret { 0 };
    };
    PlaceholderCanvasAllocation allocate_placeholder_canvas(ConnectionFromWebContent&);
    void release_placeholder_canvas(ConnectionFromWebContent&, Compositing::CanvasId);
    void commit_placeholder_canvas(Compositing::CanvasId, u64 secret, RefPtr<Gfx::PaintingSurface> source_surface, Gfx::IntSize, bool origin_clean);
    struct PlaceholderCanvasPixels {
        Gfx::ShareableBitmap pixels;
        bool origin_clean { true };
    };
    PlaceholderCanvasPixels read_placeholder_canvas_pixels(ConnectionFromWebContent&, Compositing::CanvasId, Gfx::IntRect);

private:
    CompositorState(RefPtr<Gfx::SkiaBackendContext>, RustFFI::RendererGpuDevice const*, bool scrollbars_always_shown);

    ConnectionFromWebContent* web_content_client_if_present(WebContentClientId) const;

    // What the compositor keeps of a context to paint and present its frames.
    struct PresentedContext {
        AK_MAKE_NONCOPYABLE(PresentedContext);
        AK_MAKE_NONMOVABLE(PresentedContext);

    public:
        AK_ALLOC_WITH_KMALLOC;

        PresentedContext(CompositorState&, ConnectionFromWebContent&, OwnedCanvasSurfaces);

        ConnectionFromWebContent& web_content_client;
        ContextRasterTargets raster_targets;
        // What a painting of the page of the context draws with, and what a painting of the overlays over it does.
        PainterResources page_painter_resources;
        PainterResources overlay_painter_resources;
    };

    PresentedContext* presented_context_if_present(Web::CompositorContextId);
    PresentedContext& presented_context(Web::CompositorContextId);
    ConnectionFromPresentation* presentation_if_present(PresentationId) const;

    // What the page of a context draws with: that of a presented context, or under
    // `RustFFI::STAGED_RASTERIZATION_CONTEXT_ID`, what was staged for the rasterization that is painted.
    struct PageResources {
        ConnectionFromWebContent& web_content_client;
        DrawnFonts const& fonts;
        DrawnImageFrames& image_frames;
        OwnedCanvasSurfaces const& canvas_surfaces;
    };
    Optional<PageResources> page_resources(Web::CompositorContextId);

    // The entry points of the hosts, which the logic in Rust talks to the process, paints and presents through. None of
    // them calls back into that logic.
    static RustFFI::FfiCompositorCoreHost core_host(CompositorState&);
    static RustFFI::FfiRasterHost raster_host(CompositorState&);
    // Makes the painter of a painting, which lives until the painting ends.
    Compositing::RustFFI::FfiRasterPainter begin_painting(Web::CompositorContextId, Gfx::PaintingSurface&, RustFFI::TargetState const&, RustFFI::PaintingResources, bool allows_lcd_text, float gain_map_headroom);
    static void end_painting(void* painter);
    Gfx::Font const* font_of_glyph_run(RustFFI::FfiGlyphRun const&);
    bool create_store(Web::CompositorContextId, RustFFI::StoreKind, Gfx::IntSize, RustFFI::FfiNewStore&);
    void publish_stores(PresentationId, Web::CompositorContextId, bool added, ReadonlySpan<i32> bitmap_ids, ReadonlySpan<void*> images);
    void retire_published_stores(PresentationId, Web::CompositorContextId, ReadonlySpan<i32> bitmap_ids);
    bool take_registered_image_frames(Web::CompositorContextId, ReadonlySpan<u64> image_frame_ids);
    void set_drawn_resources(Web::CompositorContextId, RustFFI::FfiDrawnResources const&);
    bool context_holds_fonts(Web::CompositorContextId, ReadonlySpan<u64> font_ids);
    // See `lend_image_frame_pixels`, `lend_video_frame_planes`, `lend_held_video_frame_planes` and `canvas_surface` of
    // `FfiRasterHost`.
    u64 lend_image_frame_pixels(Web::CompositorContextId, Compositing::ImageFrameResourceId, u64 held_pixels_id, bool gain_map, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*));
    bool image_frame_should_force_dark(Web::CompositorContextId, Compositing::ImageFrameResourceId, bool as_fill);
    static u64 lend_pixels_of_image_frame(Gfx::DecodedImageFrame const&, u64 held_pixels_id, void* receiver, void (*receive)(void*, RustFFI::FfiImageFramePixels const*));
    u64 lend_video_frame_planes(Web::CompositorContextId, Media::VideoSinkHandle, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*));
    u64 lend_held_video_frame_planes(WebContentClientId, Media::VideoSinkHandle, u64 generation, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*));
    Gfx::PaintingSurface const* canvas_surface(Web::CompositorContextId, Compositing::CanvasId);
    struct StagedRasterization;
    StagedRasterization* staged_rasterization(WebContentClientId, u64 token);
    bool staged_rasterization_has_resources(WebContentClientId, u64 token, ReadonlySpan<u64> font_ids, ReadonlySpan<u64> image_frame_ids);
    Gfx::PaintingSurface const* begin_staged_rasterization(WebContentClientId, u64 token);
    void finish_staged_rasterization(WebContentClientId, u64 token);
    CanvasHost& canvas_host_of(WebContentClientId);
    void begin_canvas_2d_painting(WebContentClientId, Compositing::CanvasId, RustFFI::FfiCanvas2DPainter&);
    bool end_canvas_2d_painting_reporting_whether_video_frames_were_sampled_on_gpu();
    void report_live_content(Web::CompositorContextId, ReadonlySpan<u64> canvas_ids, ReadonlySpan<u64> video_sink_handles, void* receiver, void (*receive)(void*, RustFFI::FfiLiveContent const*));
    bool window_server_gpu_device(RustFFI::FfiWindowServerGpuDevice&);
    Gfx::PaintingSurface const* wrap_d3d12_resource_as_surface(void* resource, Gfx::IntSize);
    void finish_gpu_work();
    u64 submit_frame(Gfx::PaintingSurface*, bool is_in_texture_of_renderer, int work_done_sync_file);
#if !defined(AK_OS_WINDOWS)
    void watch_sync_file_of_gpu_work(u64 token, int sync_file);
    void sync_file_of_gpu_work_signaled(u64 token);
#endif
    void hand_off_once_gpu_work_is_scheduled(u64 token);
    void release_store_later(Web::CompositorContextId, i32 bitmap_id);
    void gpu_work_finished(u64 token);
    void schedule_gpu_completion_check();
    void check_gpu_completions();

    VSyncScheduler& vsync_scheduler_for_display(Optional<u64> display_id);
    void set_maximum_display_refresh_rate(double);
    void present_contexts_drawing_video_sink(ConnectionFromWebContent&, Media::VideoSinkHandle);
    enum class VideoSinkUpdateResult : u8 {
        NoUnpaintedSinkRequiresUpdates,
        UnpaintedSinkRequiresUpdates,
    };
    VideoSinkUpdateResult update_all_video_sinks();
    bool context_video_sinks_require_updates(Web::CompositorContextId);
    void update_unpainted_video_sinks();
    void schedule_unpainted_video_updates();
    int unpainted_video_update_interval_ms() const;

    HashMap<Web::CompositorContextId, NonnullOwnPtr<PresentedContext>> m_presented_contexts;

    struct StagedRasterization {
        AK_MAKE_NONCOPYABLE(StagedRasterization);
        AK_MAKE_NONMOVABLE(StagedRasterization);

    public:
        AK_ALLOC_WITH_KMALLOC;

        explicit StagedRasterization(ConnectionFromWebContent& client)
            : web_content_client(client)
        {
        }

        ConnectionFromWebContent& web_content_client;
        DrawnFonts fonts;
        DrawnImageFrames image_frames;
        DisplayListRasterCache raster_cache;
        Optional<OwnedCanvasSurfaces> canvas_surfaces;
        Gfx::ShareableBitmap target_bitmap;
        RefPtr<Gfx::PaintingSurface> target_surface;
        Optional<PainterResources> painter_resources;
    };
    HashMap<WebContentClientId, HashMap<u64, NonnullOwnPtr<StagedRasterization>>> m_staged_rasterizations;
    StagedRasterization* m_painted_staged_rasterization { nullptr };

    // A screenshot whose context has descendants in other processes, which waits for those processes to paint them.
    // The context and area of a screenshot, as named by the client the Browser asked for it.
    struct ScreenshotFrame {
        WebContentClientId client;
        Compositing::ScreenshotRequestId request_id;
        Web::CompositorContextId context_id;
        Gfx::IntSize size;
        Gfx::IntPoint origin;
    };
    void take_screenshot_of_frame(ScreenshotFrame);
    void finish_screenshot(Compositing::ScreenshotRequestId, Optional<Gfx::ShareableBitmap>);
    // The screenshots waiting for their clients to name their frames.
    HashMap<Compositing::ScreenshotRequestId, WebContentClientId> m_requested_screenshots;
    struct ScreenshotPreparation {
        WebContentClientId requester;
        Compositing::ScreenshotRequestId request_id;
        HashTable<WebContentClientId> awaited_painters;
        RefPtr<Core::Timer> deadline;
    };
    void finish_screenshot_preparation_if_done(u64 preparation_id);
    void finish_screenshot_preparation(u64 preparation_id);
    HashMap<u64, ScreenshotPreparation> m_screenshot_preparations;
    u64 m_next_screenshot_preparation_id { 1 };
    u64 m_next_web_content_client_id { 1 };
    HashMap<WebContentClientId, ConnectionFromWebContent*> m_web_content_clients;
    HashMap<u64, NonnullRefPtr<Core::Timer>> m_timers;

    RefPtr<Gfx::SkiaBackendContext> m_skia_backend_context;
    RustFFI::RendererGpuDevice const* m_renderer_gpu_device { nullptr };
    CanvasSurfaceRegistry m_canvas_surface_registry;
    CanvasHost* m_canvas_host_painting_2d_context { nullptr };
    HashMap<Optional<u64>, OwnPtr<VSyncScheduler>> m_vsync_schedulers_by_display;
    double m_maximum_display_refresh_rate { 60.0 };
    HashTable<u64> m_gpu_work_in_flight;
    u64 m_next_gpu_work_token { 1 };
    Optional<u64> m_frame_being_submitted;
    Optional<u64> m_frame_submitted_with_no_gpu_work_in_flight;
    RefPtr<Core::Timer> m_gpu_completion_timer;
#ifdef USE_DIRECTX
    OwnPtr<Direct3DCompletionFence> m_gpu_completion_fence;
#endif
    // Each notifier watches a file that this owns, and keeps this alive until the file is readable.
    HashMap<u64, NonnullRefPtr<Core::Notifier>> m_gpu_work_sync_files;
    // The contexts that draw a video sink with a new frame, while the video sinks are updated for a display tick.
    Vector<u64>* m_contexts_with_new_video_frames { nullptr };

    u64 m_next_presentation_id { 1 };
    HashMap<PresentationId, ConnectionFromPresentation*> m_presentations_by_id;

    struct VideoSinkState {
        OwnPtr<VideoPresentationSink> sink;
        bool requires_updates { false };
        bool was_ticking { false };
        bool published_frame_is_up_to_date { false };
        // A client waits for one request at a time, so the request it waits for is the last one it made.
        Optional<u64> up_to_date_request_token;
#if defined(AK_OS_MACOS) || defined(USE_VULKAN_DMABUF_IMAGES)
        HashMap<u64, VideoSurfaceTextures> surface_textures;
#endif
    };
    VideoSinkState* video_sink_state(ConnectionFromWebContent&, Media::VideoSinkHandle);
    void video_sink_present_needed(ConnectionFromWebContent&, Media::VideoSinkHandle);
    void video_sink_freshness_changed(ConnectionFromWebContent&, Media::VideoSinkHandle);
    void publish_video_sink_freshness(ConnectionFromWebContent&, Media::VideoSinkHandle, VideoSinkState&);

    struct ScreenshotSink {
        WebContentClientId client;
        Media::VideoSinkHandle handle;
        bool was_asked_to_catch_up { false };
        bool is_drawn { false };
    };
    // A screenshot that waits for the video sinks it draws to catch up to their clocks, ticking or not.
    struct PendingScreenshot {
        ScreenshotFrame frame;
        Gfx::ShareableBitmap target_bitmap;
        Vector<ScreenshotSink> sinks;
        RefPtr<Core::Timer> deadline;
    };
    void catch_up_newly_drawn_screenshot_sinks(PendingScreenshot&);
    VideoSinkState* screenshot_sink_state(ScreenshotSink const&);
    bool screenshot_sinks_have_caught_up(PendingScreenshot const&);
    void paint_screenshots_whose_sinks_have_caught_up();
    void paint_pending_screenshot(u64 screenshot_id);
    HashMap<u64, PendingScreenshot> m_pending_screenshots;
    bool m_screenshot_check_is_scheduled { false };
    u64 m_next_pending_screenshot_id { 1 };
    // The frame that a video sink of the client shows now, which is null for a sink that the client does not have or
    // that shows none.
    Optional<RetainedVideoFrame> current_video_frame(ConnectionFromWebContent&, Media::VideoSinkHandle);
    void request_video_frames_in_memory();
    u64 lend_planes_of_video_frame(ConnectionFromWebContent&, Media::VideoSinkHandle, RetainedVideoFrame const&, u64 held_frame_id, void* receiver, void (*receive)(void*, RustFFI::FfiVideoFramePlanes const*));
    static bool video_sink_updates_are_needed(VideoSinkState const&);
    bool video_sink_is_painted_by_any_context(ConnectionFromWebContent*, Media::VideoSinkHandle) const;
    void update_unpainted_video_update_scheduling();
    HashMap<ConnectionFromWebContent*, HashMap<Media::VideoSinkHandle, VideoSinkState>> m_video_sink_states;
    VideoPresentationHost m_video_presentation_host;

    AnimatedImage* animated_image_mutable(ConnectionFromWebContent&, Compositing::ImageFrameResourceId);
    AnimatedImage* animated_image_with_session(ConnectionFromWebContent&, i64 session_id);
    bool animated_image_is_drawn(ConnectionFromWebContent*, Compositing::ImageFrameResourceId);
    void show_animated_image_frame(ConnectionFromWebContent*, Compositing::ImageFrameResourceId, Gfx::DecodedImageFrame const&);
    // A frame that names an animated image brings frame 0 with it, whichever frame the image is at.
    void show_animated_image_frames_in(PresentedContext&);
    void update_animated_images();
    void schedule_animated_image_update(AK::Duration delay);
    HashMap<ConnectionFromWebContent*, HashMap<u64, NonnullOwnPtr<AnimatedImage>>> m_animated_images;
    RefPtr<Core::Timer> m_animated_image_update_timer;
    RefPtr<Core::Timer> m_unpainted_video_update_timer;

    struct PlaceholderCanvas {
        ConnectionFromWebContent* owner { nullptr };
        u64 secret { 0 };
        PresentableSurfacePool presented_surfaces;
        RefPtr<Gfx::PaintingSurface> surface;
        Optional<Gfx::IntSize> size;
        bool origin_clean { true };
    };
    HashMap<Compositing::CanvasId, PlaceholderCanvas> m_placeholder_canvases;

    // What the threads that prepare the messages of WebContent wake the event loop through, to have it resume the
    // connection a message was prepared for.
    class ClientWorkQueueWake;
    NonnullRefPtr<ClientWorkQueueWake> m_client_work_queue_wake;

    // The logic of the compositor, which is Rust (compositor_core): the contexts, their scrolling and input, and when and
    // what of their frames is painted and presented. It is never entered while one of its own calls runs.
    RustFFI::CompositorCore* m_core { nullptr };
};

}
