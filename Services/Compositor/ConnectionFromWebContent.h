/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <Compositor/CanvasHost.h>
#include <Compositor/CompositorState.h>
#include <Compositor/CompositorWebContentClientEndpoint.h>
#include <Compositor/CompositorWebContentServerEndpoint.h>
#include <Compositor/RenderClockConnection.h>
#include <LibCompositing/DisplayList/DisplayListCommandsGenerated.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/DisplayList/RegisteredImageFrames.h>
#include <LibCompositing/DisplayList/RegisteredTypefaces.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Size.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibImageDecoderClient/Client.h>

namespace Compositor {

class ConnectionFromWebContent final
    : public IPC::ConnectionFromClient<CompositorWebContentClientEndpoint, CompositorWebContentServerEndpoint> {
    C_OBJECT(ConnectionFromWebContent);

public:
    virtual ~ConnectionFromWebContent() override = default;
    void notify_compositor_lost();
    void set_on_death(Function<void(ConnectionFromWebContent&)> handler) { m_on_death = move(handler); }

    // The Browser makes this channel and hands each end to the process it belongs to.
    void install_render_clock_channel(IPC::TransportHandle);

    WebContentClientId web_content_client_id() const { return m_web_content_client_id; }
    void resume_after_preparing_message() { resume_handling_messages(); }
    void post_message_to_render_clock(IPC::MessageBuffer&);
    void request_animated_image_frames(AnimatedImage::FrameRequest const&);
    // The owner of this client's canvases, which are the only ones its contexts may draw.
    Compositing::CanvasSurfaceOwnerId canvas_surface_owner_id() const { return m_canvas_host.canvas_surface_owner_id(); }
    CanvasHost& canvas_host() { return m_canvas_host; }
    Compositing::RegisteredImageFrames const& registered_image_frames() const { return m_registered_image_frames; }

private:
    explicit ConnectionFromWebContent(NonnullOwnPtr<IPC::Transport>, NonnullRefPtr<CompositorState>, int client_id);

    virtual void die() override;
    virtual void did_parse_raw_message(IPC::RawMessage&) override;

    virtual void connect_to_image_decoder(IPC::TransportHandle) override;
    virtual void add_animated_image(u64 frame_id, i64 session_id, Gfx::IntSize, Gfx::ColorSpace, Vector<u32> frame_durations_in_milliseconds, u32 loop_count) override;
    virtual void remove_animated_image(u64 frame_id) override;
    virtual void start_animated_image(u64 frame_id) override;
    virtual void stop_animated_image(u64 frame_id) override;
    virtual Messages::CompositorWebContentServer::AnimatedImageStateForTestingResponse animated_image_state_for_testing(u64 frame_id) override;
    virtual void destroy_context(Web::CompositorContextId) override;
    virtual void register_typeface(Compositing::TypefaceRegistration) override;
    virtual void unregister_typeface(u64 typeface_id) override;
    virtual void register_image_frames(Vector<Compositing::DisplayListImageFrameResource>) override;
    virtual void unregister_image_frame(Compositing::ImageFrameResourceId) override;
    virtual void describe_display_list_fonts(Web::CompositorContextId, Vector<Compositing::DisplayListFontDescription>) override;
    virtual void describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription>) override;
    virtual Messages::CompositorWebContentServer::AllocatePlaceholderCanvasResponse allocate_placeholder_canvas(Gfx::IntSize) override;
    virtual void release_placeholder_canvas(Compositing::CanvasId) override;
    virtual void commit_placeholder_canvas(Compositing::CanvasId, u64 secret, Optional<Compositing::CanvasId> source_canvas_id, Gfx::IntSize, bool origin_clean) override;
    virtual Messages::CompositorWebContentServer::GetPlaceholderCanvasPixelsResponse get_placeholder_canvas_pixels(Compositing::CanvasId, Gfx::IntRect) override;
    virtual void stage_rasterization(u64 token, Vector<Compositing::DisplayListFontDescription>, Vector<Compositing::ImageFrameResourceId>, Optional<Gfx::ShareableBitmap> target_bitmap) override;
    virtual Messages::CompositorWebContentServer::DragImageForTestingResponse drag_image_for_testing(Web::CompositorContextId, Gfx::IntPoint pixel) override;

    virtual void synchronize_for_testing() override { }
    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override;
    virtual void prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId, Web::CompositorContextId) override;
    virtual void screenshot_frame_ready(Compositing::ScreenshotRequestId, Web::CompositorContextId, Gfx::IntSize, Gfx::IntPoint origin) override;
    virtual void did_paint_contexts_for_screenshot(u64 preparation_id) override;

    bool context_is_owned_by_this_connection(Web::CompositorContextId);

    NonnullRefPtr<CompositorState> m_compositor_state;
    WebContentClientId m_web_content_client_id;
    CanvasHost m_canvas_host;
    Compositing::RegisteredTypefaces m_registered_typefaces;
    Compositing::RegisteredImageFrames m_registered_image_frames;

    Function<void(ConnectionFromWebContent&)> m_on_death;

    void drop_image_decoder();

    RefPtr<ImageDecoderClient::Client> m_image_decoder;
    RefPtr<RenderClockConnection> m_render_clock_connection;
};

}
