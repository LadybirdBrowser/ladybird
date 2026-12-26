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
#include <Compositor/CompositorWebContentServerEndpoint.h>
#include <LibCompositing/DisplayList/DisplayListCommandsGenerated.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGfx/Size.h>
#include <LibIPC/RawAttachment.h>

namespace Compositor {

// What C++ keeps of a WebContent process, and the handler of the message that C++ still takes. Rust has the connection.
class WebContentClient final : public CompositorWebContentServerStub {
    AK_MAKE_NONCOPYABLE(WebContentClient);
    AK_MAKE_NONMOVABLE(WebContentClient);
    AK_ALLOC_WITH_KMALLOC;

public:
    WebContentClient(CompositorState&, WebContentClientId);

    WebContentClientId id() const { return m_id; }
    CanvasHost& canvas_host() { return m_canvas_host; }

    // Answers false if the process misbehaved.
    bool handle_message(ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>);

private:
    virtual void did_misbehave(StringView message_name, StringView reason) override;
    void did_misbehave(StringView reason);

    virtual void stage_rasterization(u64 token, Optional<Gfx::ShareableBitmap> target_bitmap) override;

    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override { VERIFY_NOT_REACHED(); }

    CompositorState& m_compositor_state;
    WebContentClientId m_id;
    bool m_has_misbehaved { false };
    CanvasHost m_canvas_host;
};

}
