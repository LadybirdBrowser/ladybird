/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/ConnectionFromWebContent.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibWebCommon/Page/InputEvent.h>

namespace Compositor {

ConnectionFromWebContent::ConnectionFromWebContent(NonnullOwnPtr<IPC::Transport> transport, NonnullRefPtr<CompositorState> compositor_state, int client_id)
    : IPC::ConnectionFromClient<CompositorWebContentClientEndpoint, CompositorWebContentServerEndpoint>(*this, move(transport), client_id)
    , m_compositor_state(move(compositor_state))
    , m_web_content_client_id(m_compositor_state->register_web_content_client(*this))
    , m_canvas_host(m_compositor_state->skia_backend_context(), m_registered_image_frames)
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

void ConnectionFromWebContent::install_render_clock_channel(IPC::ChannelEnd<RenderClockServerEndpoint> const& client)
{
    auto connection = client.connect<RenderClockConnection>(client_id());
    if (connection.is_error()) {
        dbgln("Compositor: Could not take up a render clock channel: {}", connection.error());
        return;
    }
    // A new channel replaces the one before it, whose requests were for the contexts the process armed then.
    m_render_clock_connection = connection.release_value();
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
    m_open_animations.clear();
    m_still_image_decodes.clear();
    m_image_decoder = nullptr;
}

void ConnectionFromWebContent::set_image_decoder(RefPtr<ImageDecoderClient::Client> image_decoder)
{
    drop_image_decoder();
    m_image_decoder = move(image_decoder);
    m_compositor_state->image_decoder_changed(*this, exchange(m_image_decoder_has_answered, false));
}

bool ConnectionFromWebContent::ensure_image_decoder()
{
    if (m_image_decoder)
        return true;
    if (!exchange(m_has_requested_image_decoder, true))
        async_request_image_decoder_channel();
    return false;
}

void ConnectionFromWebContent::connect_to_image_decoder(IPC::ChannelEnd<ImageDecoderClientEndpoint> end)
{
    m_has_requested_image_decoder = false;
    auto image_decoder = end.connect<ImageDecoderClient::Client>();
    if (image_decoder.is_error()) {
        dbgln("Compositor: Could not take up an image decoder channel: {}", image_decoder.error());
        return;
    }
    image_decoder.value()->on_death = [this] { set_image_decoder(nullptr); };
    set_image_decoder(image_decoder.release_value());
}

void ConnectionFromWebContent::image_decoder_is_in_use(IPC::Reply<bool> reply)
{
    reply(!m_still_image_decodes.is_empty() || !m_open_animations.is_empty());
}

bool ConnectionFromWebContent::decode_still_image(Compositing::ImageFrameResourceId id, u8 reduction_denominator)
{
    if (!ensure_image_decoder())
        return false;
    auto image = m_registered_image_frames.image_frame(id);
    VERIFY(image);
    auto decode = make<IPC::ReplyScope>();
    auto size = Gfx::reduced_size(image->natural_size(), reduction_denominator);
    m_image_decoder->async_decode_image(image->encoded_data(), size, {}, {}, decode->track([this, id, size](IPC::ReplyOr<ImageDecoder::ImageResult> response) {
        still_image_was_decoded(id, size, move(response));
    }));
    m_still_image_decodes.set(id, move(decode));
    return true;
}

void ConnectionFromWebContent::cancel_decode_of_still_image(Compositing::ImageFrameResourceId id)
{
    m_still_image_decodes.remove(id);
}

// The image decoder parses untrusted data, so its answer is only taken for what it was asked for.
static ErrorOr<Gfx::DecodedImageFrame> still_image_frame_from(ImageDecoder::ImageData image, Gfx::IntSize expected_size)
{
    if (image.session_id != 0 || image.bitmaps.bitmaps.size() != 1 || !image.bitmaps.bitmaps.first())
        return Error::from_string_literal("Not a still image");
    auto bitmap = image.bitmaps.bitmaps.first().release_nonnull();
    if (bitmap->size() != expected_size)
        return Error::from_string_literal("Not of the size asked for");
    return Gfx::DecodedImageFrame::create(*bitmap, move(image.color_profile), move(image.gain_map));
}

void ConnectionFromWebContent::still_image_was_decoded(Compositing::ImageFrameResourceId id, Gfx::IntSize size, IPC::ReplyOr<ImageDecoder::ImageResult> response)
{
    // NB: Losing the decoder ends all of its decodes together.
    if (response.is_error())
        return;
    m_image_decoder_has_answered = true;
    // NB: This runs in the callback that the decode holds.
    auto decode = m_still_image_decodes.take(id);
    auto image = m_registered_image_frames.image_frame(id);
    if (!image)
        return;

    auto result = response.release_value();
    // NB: A still image has no animation to decode, but a session that was opened anyway is closed.
    if (auto const* data = result.get_pointer<ImageDecoder::ImageData>(); data && data->session_id != 0)
        m_image_decoder->async_stop_animation_decode(data->session_id);
    auto frame = [&] -> ErrorOr<Gfx::DecodedImageFrame> {
        if (result.has<String>())
            return Error::from_string_literal("The image decoder failed");
        return still_image_frame_from(move(result.get<ImageDecoder::ImageData>()), size);
    }();
    if (frame.is_error())
        dbgln("Compositor: Could not decode a still image at {}: {}", size, frame.error());
    m_compositor_state->still_image_was_decoded(*this, id, *image, frame.is_error() ? OptionalNone {} : Optional<Gfx::DecodedImageFrame> { frame.release_value() });
}

void ConnectionFromWebContent::drop_pixels_of_still_image(Compositing::ImageFrameResourceId id)
{
    if (auto image = m_registered_image_frames.image_frame(id))
        image->replace_pixels({});
}

void ConnectionFromWebContent::set_image_animation_start_time(Compositing::ImageFrameResourceId id, Optional<MonotonicTime> start_time)
{
    m_compositor_state->set_image_animation_start_time(*this, id, start_time);
}

Messages::CompositorWebContentServer::AnimatedImageStateForTestingResponse ConnectionFromWebContent::animated_image_state_for_testing(Compositing::ImageFrameResourceId id)
{
    auto const* image = m_compositor_state->animated_image(*this, id);
    if (!image)
        return { false, 0, 0, 0 };
    auto now = MonotonicTime::now();
    return { image->is_animating(now), image->frame_index_at(now), image->shown_frame_index(), image->loops_completed_at(now) };
}

bool ConnectionFromWebContent::decode_frames_of_animated_image(Compositing::ImageFrameResourceId id, u32 start_frame_index)
{
    if (!ensure_image_decoder())
        return false;
    auto& decode = m_open_animations.ensure(id, [&] {
        m_image_decoder->async_open_animation(id.value(), m_registered_image_frames.image_frame(id)->encoded_data());
        return make<IPC::ReplyScope>();
    });
    m_image_decoder->async_decode_animation_frames(id.value(), start_frame_index, AnimatedImage::FRAMES_PER_REQUEST, decode->track([this, id](IPC::ReplyOr<ImageDecoder::FrameResult> response) {
        // NB: Losing the decoder ends all of its decodes together.
        if (response.is_error())
            return;
        m_image_decoder_has_answered = true;
        auto frames = response.release_value();
        Vector<NonnullRefPtr<Gfx::Bitmap>> bitmaps;
        if (auto* sequence = frames.get_pointer<Gfx::BitmapSequence>()) {
            for (auto& bitmap : sequence->bitmaps) {
                if (bitmap)
                    bitmaps.append(bitmap.release_nonnull());
            }
        }
        m_compositor_state->animated_image_frames_decoded(*this, id, move(bitmaps));
    }));
    return true;
}

void ConnectionFromWebContent::close_animation(Compositing::ImageFrameResourceId id)
{
    if (m_open_animations.remove(id))
        m_image_decoder->async_close_animation(id.value());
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

void ConnectionFromWebContent::register_encoded_images(Vector<Compositing::EncodedImageResource> images)
{
    for (auto& image : images) {
        if (image.animation.has_value()) {
            m_compositor_state->register_animated_image(*this, image);
        } else {
            Optional<u8> reduction_denominator_of_pixels;
            if (image.pixels.has_value())
                reduction_denominator_of_pixels = Gfx::reduction_denominator_giving(image.pixels->size(), image.natural_size);
            if (reduction_denominator_of_pixels.has_value() != image.pixels.has_value()) {
                did_misbehave("WebContent registered an encoded image with pixels of another one");
                return;
            }
            m_compositor_state->register_still_image(*this, image, reduction_denominator_of_pixels);
        }
        m_registered_image_frames.register_encoded_image(move(image));
    }
}

void ConnectionFromWebContent::unregister_image_frame(Compositing::ImageFrameResourceId image_frame_id)
{
    m_still_image_decodes.remove(image_frame_id);
    m_compositor_state->unregister_still_image(*this, image_frame_id);
    close_animation(image_frame_id);
    m_compositor_state->unregister_animated_image(*this, image_frame_id);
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

void ConnectionFromWebContent::prepare_remote_descendants_for_screenshot(Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id, IPC::Reply<> reply)
{
    m_compositor_state->prepare_remote_descendants_for_screenshot(*this, request_id, context_id, move(reply));
}

void ConnectionFromWebContent::screenshot_frame_ready(Compositing::ScreenshotRequestId request_id, Web::CompositorContextId context_id, Gfx::IntSize size, Gfx::IntPoint origin)
{
    m_compositor_state->screenshot_frame_ready(*this, request_id, context_id, size, origin);
}

}
