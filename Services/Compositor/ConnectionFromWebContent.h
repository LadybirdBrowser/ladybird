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
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibIPC/ReplyScope.h>
#include <LibImageDecoderClient/Client.h>

class ImageDecoderClientEndpoint;
class RenderClockServerEndpoint;

namespace Compositor {

class ConnectionFromWebContent final
    : public IPC::ConnectionFromClient<CompositorWebContentClientEndpoint, CompositorWebContentServerEndpoint> {
    C_OBJECT(ConnectionFromWebContent);

public:
    virtual ~ConnectionFromWebContent() override = default;
    void notify_compositor_lost();
    void set_on_death(Function<void(ConnectionFromWebContent&)> handler) { m_on_death = move(handler); }

    // The Browser makes this channel and hands each end to the process it belongs to.
    void install_render_clock_channel(IPC::ChannelEnd<RenderClockServerEndpoint> const&);

    WebContentClientId web_content_client_id() const { return m_web_content_client_id; }
    void resume_after_preparing_message() { resume_handling_messages(); }
    void post_message_to_render_clock(IPC::MessageBuffer&);
    // These answer whether there is an image decoder to ask. Without one, WebContent is asked for a channel to it.
    [[nodiscard]] bool decode_frames_of_animated_image(Compositing::ImageFrameResourceId, u32 start_frame_index, u8 reduction_denominator);
    [[nodiscard]] bool decode_still_image(Compositing::ImageFrameResourceId, u8 reduction_denominator);
    void close_animation(Compositing::ImageFrameResourceId);
    void cancel_decode_of_still_image(Compositing::ImageFrameResourceId);
    void drop_pixels_of_still_image(Compositing::ImageFrameResourceId);
    CanvasHost& canvas_host() { return m_canvas_host; }
    Compositing::RegisteredImageFrames const& registered_image_frames() const { return m_registered_image_frames; }

private:
    explicit ConnectionFromWebContent(NonnullOwnPtr<IPC::Transport>, NonnullRefPtr<CompositorState>, int client_id);

    virtual void die() override;
    virtual void did_parse_raw_message(IPC::RawMessage&) override;

    virtual void connect_to_image_decoder(IPC::ChannelEnd<ImageDecoderClientEndpoint>) override;
    virtual void image_decoder_is_in_use(IPC::Reply<bool>) override;
    virtual void set_image_animation_start_time(Compositing::ImageFrameResourceId, Optional<MonotonicTime> start_time) override;
    virtual Messages::CompositorWebContentServer::AnimatedImageStateForTestingResponse animated_image_state_for_testing(Compositing::ImageFrameResourceId) override;
    virtual void destroy_context(Web::CompositorContextId) override;
    virtual void register_typeface(Compositing::TypefaceRegistration) override;
    virtual void unregister_typeface(u64 typeface_id) override;
    virtual void register_image_frames(Vector<Compositing::DisplayListImageFrameResource>) override;
    virtual void register_encoded_images(Vector<Compositing::EncodedImageResource>) override;
    virtual void unregister_image_frame(Compositing::ImageFrameResourceId) override;
    virtual void describe_display_list_fonts(Web::CompositorContextId, Vector<Compositing::DisplayListFontDescription>) override;
    virtual void describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription>) override;
    virtual void stage_rasterization(u64 token, Vector<Compositing::DisplayListFontDescription>, Vector<Compositing::ImageFrameResourceId>, Optional<Gfx::ShareableBitmap> target_bitmap) override;
    virtual Messages::CompositorWebContentServer::DragImageForTestingResponse drag_image_for_testing(Web::CompositorContextId, Gfx::IntPoint pixel) override;

    virtual void synchronize_for_testing() override { }
    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override;
    virtual void prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId, Web::CompositorContextId, IPC::Reply<>) override;
    virtual void screenshot_frame_ready(Compositing::ScreenshotRequestId, Web::CompositorContextId, Gfx::IntSize, Gfx::IntPoint origin) override;

    bool context_is_owned_by_this_connection(Web::CompositorContextId);

    NonnullRefPtr<CompositorState> m_compositor_state;
    WebContentClientId m_web_content_client_id;
    Compositing::RegisteredTypefaces m_registered_typefaces;
    Compositing::RegisteredImageFrames m_registered_image_frames;
    CanvasHost m_canvas_host;

    Function<void(ConnectionFromWebContent&)> m_on_death;

    bool ensure_image_decoder();
    void set_image_decoder(RefPtr<ImageDecoderClient::Client>);
    void drop_image_decoder();
    void still_image_was_decoded(Compositing::ImageFrameResourceId, Gfx::IntSize, IPC::ReplyOr<ImageDecoder::ImageResult>);

    RefPtr<ImageDecoderClient::Client> m_image_decoder;
    bool m_image_decoder_has_answered { false };
    bool m_has_requested_image_decoder { false };
    // The animations the image decoder has open, by image id, each with the frames that it was asked for.
    HashMap<Compositing::ImageFrameResourceId, NonnullOwnPtr<IPC::ReplyScope>> m_open_animations;
    // The decodes of still images the image decoder was asked for, by image id.
    HashMap<Compositing::ImageFrameResourceId, NonnullOwnPtr<IPC::ReplyScope>> m_still_image_decodes;
    RefPtr<RenderClockConnection> m_render_clock_connection;
};

}
