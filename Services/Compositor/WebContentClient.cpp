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
    , m_canvas_host(m_compositor_state.skia_backend_context())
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

void WebContentClient::stage_rasterization(u64 token, Optional<Gfx::ShareableBitmap> target_bitmap)
{
    if (!m_compositor_state.stage_rasterization(m_id, token, move(target_bitmap)))
        did_misbehave("WebContent staged a rasterization under a token in use"sv);
}

}
