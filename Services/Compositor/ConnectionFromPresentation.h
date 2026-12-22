/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <Compositor/CompositorPresentationClientEndpoint.h>
#include <Compositor/CompositorPresentationServerEndpoint.h>
#include <Compositor/CompositorState.h>
#include <LibIPC/ConnectionFromClient.h>

namespace Compositor {

// Carries the frames of the contexts bound to it, the release of their buffers and the input to them.
class ConnectionFromPresentation final
    : public IPC::ConnectionFromClient<CompositorPresentationClientEndpoint, CompositorPresentationServerEndpoint> {
    C_OBJECT(ConnectionFromPresentation);

public:
    virtual ~ConnectionFromPresentation() override;

    void set_on_death(Function<void()> on_death) { m_on_death = move(on_death); }

    PresentationId presentation_id() const { return m_presentation_id; }

private:
    ConnectionFromPresentation(NonnullOwnPtr<IPC::Transport>, NonnullRefPtr<CompositorState>, RustFFI::FfiPresentationCapabilities const&);

    virtual void die() override;

    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override;
    virtual void take_frame_snapshot(Web::CompositorContextId, IPC::Reply<Optional<Gfx::ShareableBitmap>>) override;

    bool is_bound_to(Web::CompositorContextId) const;

    NonnullRefPtr<CompositorState> m_compositor_state;
    PresentationId m_presentation_id;
    Function<void()> m_on_death;
};

}
