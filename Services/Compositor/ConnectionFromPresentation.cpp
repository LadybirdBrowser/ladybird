/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/ConnectionFromPresentation.h>
#include <LibIPC/Transport.h>

namespace Compositor {

ConnectionFromPresentation::ConnectionFromPresentation(NonnullOwnPtr<IPC::Transport> transport, NonnullRefPtr<CompositorState> compositor_state, RustFFI::FfiPresentationCapabilities const& capabilities)
    : IPC::ConnectionFromClient<CompositorPresentationClientEndpoint, CompositorPresentationServerEndpoint>(*this, move(transport), 1)
    , m_compositor_state(move(compositor_state))
{
    m_presentation_id = m_compositor_state->register_presentation(*this, capabilities);
}

ConnectionFromPresentation::~ConnectionFromPresentation()
{
    m_compositor_state->unregister_presentation(*this);
}

void ConnectionFromPresentation::die()
{
    auto protector = NonnullRefPtr { *this };
    m_compositor_state->unregister_presentation(*this);
    if (auto on_death = move(m_on_death))
        on_death();
}

bool ConnectionFromPresentation::is_bound_to(Web::CompositorContextId context_id) const
{
    return m_compositor_state->presentation_for_context(context_id) == this;
}

ErrorOr<OwnPtr<IPC::MessageBuffer>> ConnectionFromPresentation::handle_raw(IPC::RawMessage& message)
{
    auto outcome = m_compositor_state->handle_message_from_presentation(m_presentation_id, message);
    if (outcome.misbehavior.has_value())
        did_misbehave(outcome.misbehavior->characters());
    return nullptr;
}

void ConnectionFromPresentation::take_frame_snapshot(Web::CompositorContextId context_id, u64 request_id)
{
    Optional<Gfx::ShareableBitmap> snapshot;
    if (is_bound_to(context_id))
        snapshot = m_compositor_state->take_frame_snapshot(context_id);
    async_did_take_frame_snapshot(request_id, move(snapshot));
}

}
