/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <Compositor/ConnectionFromWebContent.h>
#include <LibGfx/ColorSpace.h>
#include <LibWebCommon/Page/InputEvent.h>

namespace Compositor {

ConnectionFromWebContent::ConnectionFromWebContent(NonnullOwnPtr<IPC::Transport> transport, NonnullRefPtr<CompositorState> compositor_state, int client_id)
    : IPC::ConnectionFromClient<CompositorWebContentClientEndpoint, CompositorWebContentServerEndpoint>(*this, move(transport), client_id)
    , m_compositor_state(move(compositor_state))
    , m_web_content_client_id(m_compositor_state->register_web_content_client(*this))
    , m_canvas_host(m_compositor_state->skia_backend_context(), m_compositor_state->canvas_surface_registry(), m_video_frame_holds)
{
    set_message_readiness_check([this](IPC::Message const& message) {
        return m_compositor_state->is_web_content_message_ready(m_web_content_client_id, message.message_id());
    });
}

void ConnectionFromWebContent::did_parse_raw_message(IPC::RawMessage& message)
{
    if (message.endpoint_magic() == CompositorWebContentServerEndpoint::static_magic())
        m_compositor_state->prepare_message_from_web_content(m_web_content_client_id, message);
}

void ConnectionFromWebContent::die()
{
    auto protector = NonnullRefPtr { *this };
    drop_image_decoder();
    m_compositor_state->destroy_contexts_for_web_content_client(*this);
    if (m_on_death)
        m_on_death(*this);
}

void ConnectionFromWebContent::install_video_presentation_channel(IPC::TransportHandle handle)
{
    auto connection_or_error = VideoPresentationClient::create(
        m_compositor_state->video_presentation_host(), move(handle),
        [this](Media::VideoSinkHandle video_sink_handle, NonnullOwnPtr<VideoPresentationSink> sink) {
            m_compositor_state->on_video_sink_ready(*this, video_sink_handle, move(sink));
        },
        [this](Media::VideoSinkHandle video_sink_handle, VideoSinkEffect effect) {
            m_compositor_state->apply_video_sink_effect(*this, video_sink_handle, effect);
        });
    if (connection_or_error.is_error()) {
        dbgln("Compositor: Could not take up a video presentation channel: {}", connection_or_error.error());
        return;
    }
    m_video_presentation_connection = connection_or_error.release_value();
    m_compositor_state->create_video_edges(*this);

    dbgln_if(VIDEO_PRESENTATION_CHANNEL_DEBUG, "Compositor: established video presentation channel for WebContent (client_id={})", client_id());
}

void ConnectionFromWebContent::install_render_clock_channel(IPC::TransportHandle handle)
{
    auto transport_or_error = handle.create_transport();
    if (transport_or_error.is_error()) {
        dbgln("Compositor: Could not take up a render clock channel: {}", transport_or_error.error());
        return;
    }
    // A new channel replaces the one before it, whose requests were for the contexts the process armed then.
    m_render_clock_connection = RenderClockConnection::construct(transport_or_error.release_value(), client_id());
    m_render_clock_connection->on_raw_message = [this](IPC::RawMessage& message) {
        auto outcome = m_compositor_state->handle_message_from_render_clock(web_content_client_id(), message);
        if (outcome.misbehavior.has_value())
            did_misbehave(outcome.misbehavior->characters());
    };
}

void ConnectionFromWebContent::drop_image_decoder()
{
    if (!m_image_decoder)
        return;
    m_image_decoder->on_death = nullptr;
    m_image_decoder->on_animation_frames_decoded = nullptr;
    m_image_decoder->on_animation_decode_failed = nullptr;
    m_image_decoder = nullptr;
}

void ConnectionFromWebContent::connect_to_image_decoder(IPC::TransportHandle handle)
{
    // NB: A new channel means a new decoder, whose sessions the ones of the old decoder must not be confused with.
    m_compositor_state->animated_image_decoder_lost(*this);
    drop_image_decoder();

    auto transport_or_error = handle.create_transport();
    if (transport_or_error.is_error()) {
        dbgln("Compositor: Could not take up an image decoder channel: {}", transport_or_error.error());
        return;
    }
    m_image_decoder = make_ref_counted<ImageDecoderClient::Client>(transport_or_error.release_value());
    m_image_decoder->on_death = [this] {
        m_compositor_state->animated_image_decoder_lost(*this);
        drop_image_decoder();
    };
    m_image_decoder->on_animation_frames_decoded = [this](i64 session_id, Vector<NonnullRefPtr<Gfx::Bitmap>> bitmaps) {
        m_compositor_state->animated_image_frames_decoded(*this, session_id, move(bitmaps));
    };
    m_image_decoder->on_animation_decode_failed = [this](i64 session_id, String) {
        m_compositor_state->animated_image_decode_failed(*this, session_id);
    };
}

void ConnectionFromWebContent::add_animated_image(u64 frame_id, i64 session_id, Gfx::IntSize size, Gfx::ColorSpace color_space, Vector<u32> frame_durations_in_milliseconds, u32 loop_count)
{
    if (frame_durations_in_milliseconds.is_empty()) {
        did_misbehave("WebContent added an animated image with no frames");
        return;
    }
    m_compositor_state->add_animated_image(*this, Compositing::ImageFrameResourceId { frame_id },
        { .session_id = session_id, .size = size, .color_space = move(color_space), .frame_durations_in_milliseconds = move(frame_durations_in_milliseconds), .loop_count = loop_count });
}

void ConnectionFromWebContent::remove_animated_image(u64 frame_id)
{
    m_compositor_state->remove_animated_image(*this, Compositing::ImageFrameResourceId { frame_id });
}

void ConnectionFromWebContent::start_animated_image(u64 frame_id)
{
    m_compositor_state->start_animated_image(*this, Compositing::ImageFrameResourceId { frame_id });
}

void ConnectionFromWebContent::stop_animated_image(u64 frame_id)
{
    m_compositor_state->stop_animated_image(*this, Compositing::ImageFrameResourceId { frame_id });
}

Messages::CompositorWebContentServer::AnimatedImageStateForTestingResponse ConnectionFromWebContent::animated_image_state_for_testing(u64 frame_id)
{
    auto const* image = m_compositor_state->animated_image(*this, Compositing::ImageFrameResourceId { frame_id });
    if (!image)
        return { false, 0, 0, 0 };
    auto now = MonotonicTime::now();
    return { image->is_animating(now), image->frame_index_at(now), image->shown_frame_index(), image->loops_completed_at(now) };
}

void ConnectionFromWebContent::request_animated_image_frames(AnimatedImage::FrameRequest const& request)
{
    if (m_image_decoder)
        m_image_decoder->request_animation_frames(request.session_id, request.start_frame_index, request.count);
}

void ConnectionFromWebContent::add_video_sink(Media::VideoSinkHandle video_sink_handle, NonnullRefPtr<Compositing::VideoFramePresentationPage> presentation_page)
{
    m_video_frame_holds.add_sink(video_sink_handle, move(presentation_page));
    m_compositor_state->add_video_sink(*this, video_sink_handle);
}

void ConnectionFromWebContent::remove_video_sink(Media::VideoSinkHandle video_sink_handle)
{
    m_video_frame_holds.remove_sink(video_sink_handle);
    m_canvas_host.forget_video_sink(video_sink_handle);
    m_compositor_state->remove_video_sink(*this, video_sink_handle);
}

void ConnectionFromWebContent::release_video_frame_hold(Media::VideoSinkHandle video_sink_handle, u64 generation)
{
    if (m_video_frame_holds.release_hold(video_sink_handle, generation).is_error())
        did_misbehave("WebContent released a video frame hold that it did not take");
}

void ConnectionFromWebContent::video_sink_presented_frame(Media::VideoSinkHandle video_sink_handle, Optional<RetainedVideoFrame> frame, VideoSinkFrameCounts new_frame_counts)
{
    m_video_frame_holds.present_frame(video_sink_handle, move(frame), new_frame_counts);
}

void ConnectionFromWebContent::video_sink_counted_frames(Media::VideoSinkHandle video_sink_handle, VideoSinkFrameCounts new_frame_counts)
{
    m_video_frame_holds.add_frame_counts(video_sink_handle, new_frame_counts);
}

void ConnectionFromWebContent::bring_video_sink_up_to_date(Media::VideoSinkHandle video_sink_handle, u64 token)
{
    m_compositor_state->bring_video_sink_up_to_date(*this, video_sink_handle, token);
}

void ConnectionFromWebContent::video_sink_frame_freshness_changed(Media::VideoSinkHandle video_sink_handle, bool frame_is_up_to_date)
{
    m_video_frame_holds.set_frame_is_up_to_date(video_sink_handle, frame_is_up_to_date);
}

void ConnectionFromWebContent::create_video_edge(Media::VideoSinkHandle video_sink_handle)
{
    if (!m_video_presentation_connection)
        return;
    auto result = m_video_presentation_connection->create_edge(video_sink_handle);
    if (result.is_error())
        dbgln("Compositor: Not showing video sink {}: {}", video_sink_handle.value(), result.error());
}

void ConnectionFromWebContent::release_video_edge(Media::VideoSinkHandle video_sink_handle)
{
    if (m_video_presentation_connection)
        m_video_presentation_connection->release_edge(video_sink_handle);
}

void ConnectionFromWebContent::notify_compositor_lost()
{
    async_did_lose_compositor();
}

void ConnectionFromWebContent::post_message_to_render_clock(IPC::MessageBuffer& buffer)
{
    if (m_render_clock_connection)
        (void)m_render_clock_connection->post_message(buffer);
}

ErrorOr<OwnPtr<IPC::MessageBuffer>> ConnectionFromWebContent::handle_raw(IPC::RawMessage& message)
{
    auto outcome = m_compositor_state->handle_message_from_web_content(web_content_client_id(), message);
    if (outcome.misbehavior.has_value()) {
        did_misbehave(outcome.misbehavior->characters());
        return nullptr;
    }
    return move(outcome.response);
}

bool ConnectionFromWebContent::context_is_owned_by_this_connection(Web::CompositorContextId context_id)
{
    switch (m_compositor_state->check_context_owner(context_id, web_content_client_id())) {
    case CompositorState::ContextOwnerCheckResult::OwnedByClient:
        return true;
    case CompositorState::ContextOwnerCheckResult::ContextUnavailable:
        return false;
    case CompositorState::ContextOwnerCheckResult::ConflictingOwner:
        did_misbehave("WebContent tried to use a compositor context owned by another connection");
        return false;
    }

    VERIFY_NOT_REACHED();
}

void ConnectionFromWebContent::destroy_context(Web::CompositorContextId context_id)
{
    if (!context_is_owned_by_this_connection(context_id))
        return;
    m_compositor_state->destroy_context(context_id);
}

void ConnectionFromWebContent::register_typeface(Compositing::TypefaceRegistration registration)
{
    if (!m_registered_typefaces.register_typeface(move(registration)))
        did_misbehave("WebContent registered a typeface under an id that names another one");
}

void ConnectionFromWebContent::unregister_typeface(u64 typeface_id)
{
    m_registered_typefaces.unregister_typeface(typeface_id);
}

void ConnectionFromWebContent::register_image_frames(Vector<Compositing::DisplayListImageFrameResource> image_frames)
{
    for (auto& image_frame : image_frames)
        m_registered_image_frames.register_image_frame(move(image_frame));
}

void ConnectionFromWebContent::unregister_image_frame(Compositing::ImageFrameResourceId image_frame_id)
{
    m_registered_image_frames.unregister_image_frame(image_frame_id);
}

void ConnectionFromWebContent::describe_display_list_fonts(Web::CompositorContextId context_id, Vector<Compositing::DisplayListFontDescription> fonts)
{
    if (!context_is_owned_by_this_connection(context_id))
        return;
    if (!m_compositor_state->describe_display_list_fonts(context_id, fonts, m_registered_typefaces))
        did_misbehave("WebContent described a font of a typeface it has not registered");
}

void ConnectionFromWebContent::describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription> fonts)
{
    if (!m_canvas_host.describe_canvas_2d_fonts(fonts, m_registered_typefaces))
        did_misbehave("WebContent described a font of a typeface it has not registered");
}

void ConnectionFromWebContent::stage_rasterization(u64 token, Vector<Compositing::DisplayListFontDescription> fonts, Vector<Compositing::ImageFrameResourceId> image_frame_ids, Optional<Gfx::ShareableBitmap> target_bitmap)
{
    if (!m_compositor_state->stage_rasterization(*this, token, fonts, image_frame_ids, m_registered_typefaces, move(target_bitmap)))
        did_misbehave("WebContent staged a rasterization under a token in use, or with a typeface or an image frame it has not registered");
}

Messages::CompositorWebContentServer::DragImageForTestingResponse ConnectionFromWebContent::drag_image_for_testing(Web::CompositorContextId context_id, Gfx::IntPoint pixel)
{
    if (!context_is_owned_by_this_connection(context_id))
        return { {}, {} };
    Optional<Gfx::Color> pixel_color;
    auto rect = m_compositor_state->drag_image_for_testing(*this, context_id, pixel, pixel_color);
    return { rect, pixel_color };
}

Messages::CompositorWebContentServer::AllocatePlaceholderCanvasResponse ConnectionFromWebContent::allocate_placeholder_canvas(Gfx::IntSize size)
{
    auto allocation = m_compositor_state->allocate_placeholder_canvas(*this, size);
    return { allocation.canvas_id, allocation.secret };
}

void ConnectionFromWebContent::release_placeholder_canvas(Compositing::CanvasId canvas_id)
{
    m_compositor_state->release_placeholder_canvas(*this, canvas_id);
}

void ConnectionFromWebContent::commit_placeholder_canvas(Compositing::CanvasId canvas_id, u64 secret, Optional<Compositing::CanvasId> source_canvas_id, Gfx::IntSize size, bool origin_clean)
{
    RefPtr<Gfx::PaintingSurface> source_surface;
    if (source_canvas_id.has_value()) {
        source_surface = m_canvas_host.presented_surface(*source_canvas_id);
        if (!source_surface)
            return;
    }
    m_compositor_state->commit_placeholder_canvas(canvas_id, secret, move(source_surface), size, origin_clean);
}

Messages::CompositorWebContentServer::GetPlaceholderCanvasPixelsResponse ConnectionFromWebContent::get_placeholder_canvas_pixels(Compositing::CanvasId canvas_id, Gfx::IntRect rect)
{
    auto result = m_compositor_state->read_placeholder_canvas_pixels(*this, canvas_id, rect);
    return { move(result.pixels), result.origin_clean };
}

void ConnectionFromWebContent::did_paint_contexts_for_screenshot(u64 preparation_id)
{
    m_compositor_state->did_paint_contexts_for_screenshot(*this, preparation_id);
}

void ConnectionFromWebContent::prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id)
{
    m_compositor_state->prepare_remote_descendants_for_screenshot(*this, request_id, context_id);
}

void ConnectionFromWebContent::screenshot_frame_ready(Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id, Gfx::IntSize size, Gfx::IntPoint origin)
{
    m_compositor_state->screenshot_frame_ready(*this, request_id, context_id, size, origin);
}

}
