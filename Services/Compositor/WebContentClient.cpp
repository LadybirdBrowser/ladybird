/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Queue.h>
#include <Compositor/WebContentClient.h>

namespace Compositor {

WebContentClient::WebContentClient(CompositorState& compositor_state, WebContentClientId id)
    : m_compositor_state(compositor_state)
    , m_id(id)
    , m_canvas_host(m_compositor_state.skia_backend_context(), m_registered_image_frames)
{
}

bool WebContentClient::handle_message(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> raw_attachments)
{
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : IPC::adopt_raw_attachments(raw_attachments))
        attachments.enqueue(move(attachment));
    auto message = CompositorWebContentServerEndpoint::decode_message(bytes, attachments);
    if (message.is_error()) {
        dbgln("Compositor: Could not decode a message of WebContent: {}", message.error());
        return false;
    }
    auto response = MUST(handle(message.release_value()));
    VERIFY(!response);
    return !m_has_misbehaved;
}

void WebContentClient::did_misbehave(StringView message_name, StringView reason)
{
    Stub::did_misbehave(message_name, reason);
    m_has_misbehaved = true;
}

void WebContentClient::did_misbehave(StringView reason)
{
    dbgln("Compositor: {}", reason);
    m_has_misbehaved = true;
}

bool WebContentClient::owns_context(Web::CompositorContextId context_id)
{
    switch (m_compositor_state.check_context_owner(context_id, m_id)) {
    case CompositorState::ContextOwnerCheckResult::OwnedByClient:
        return true;
    case CompositorState::ContextOwnerCheckResult::ContextUnavailable:
        return false;
    case CompositorState::ContextOwnerCheckResult::ConflictingOwner:
        did_misbehave("WebContent tried to use a compositor context owned by another connection"sv);
        return false;
    }

    VERIFY_NOT_REACHED();
}

void WebContentClient::register_typeface(Compositing::TypefaceRegistration registration)
{
    if (!m_registered_typefaces.register_typeface(move(registration)))
        did_misbehave("WebContent registered a typeface under an id that names another one"sv);
}

void WebContentClient::unregister_typeface(u64 typeface_id)
{
    m_registered_typefaces.unregister_typeface(typeface_id);
}

void WebContentClient::register_image_frames(Vector<Compositing::DisplayListImageFrameResource> image_frames)
{
    for (auto& image_frame : image_frames)
        m_registered_image_frames.register_image_frame(move(image_frame));
}

void WebContentClient::register_encoded_images(Vector<Compositing::EncodedImageResource> images)
{
    for (auto& image : images) {
        if (image.animation.has_value()) {
            m_compositor_state.register_animated_image(*this, image);
        } else if (!m_compositor_state.register_still_image(*this, image)) {
            did_misbehave("WebContent registered an encoded image with pixels of another one"sv);
            return;
        }
        m_registered_image_frames.register_encoded_image(move(image));
    }
}

void WebContentClient::unregister_image_frame(Compositing::ImageFrameResourceId image_frame_id)
{
    m_compositor_state.unregister_encoded_image(*this, image_frame_id);
    m_registered_image_frames.unregister_image_frame(image_frame_id);
}

void WebContentClient::describe_display_list_fonts(Web::CompositorContextId context_id, Vector<Compositing::DisplayListFontDescription> fonts)
{
    if (!owns_context(context_id))
        return;
    if (!m_compositor_state.describe_display_list_fonts(context_id, fonts, m_registered_typefaces))
        did_misbehave("WebContent described a font of a typeface it has not registered"sv);
}

void WebContentClient::describe_canvas_2d_fonts(Vector<Compositing::DisplayListFontDescription> fonts)
{
    if (!m_canvas_host.describe_canvas_2d_fonts(fonts, m_registered_typefaces))
        did_misbehave("WebContent described a font of a typeface it has not registered"sv);
}

void WebContentClient::stage_rasterization(u64 token, Vector<Compositing::DisplayListFontDescription> fonts, Vector<Compositing::ImageFrameResourceId> image_frame_ids, Optional<Gfx::ShareableBitmap> target_bitmap)
{
    if (!m_compositor_state.stage_rasterization(*this, token, fonts, image_frame_ids, m_registered_typefaces, move(target_bitmap)))
        did_misbehave("WebContent staged a rasterization under a token in use, or with a typeface or an image frame it has not registered"sv);
}

}
