/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <Compositor/CompositorControlClientEndpoint.h>
#include <Compositor/CompositorControlServerEndpoint.h>
#include <LibGfx/DrmRenderNode.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibWebView/ChildIdentity.h>
#include <LibWebView/Forward.h>

namespace WebView {

class WEBVIEW_API CompositorClient final
    : public IPC::ConnectionToServer<CompositorControlClientEndpoint, CompositorControlServerEndpoint>
    , public CompositorControlClientEndpoint {
    C_OBJECT_ABSTRACT(CompositorClient)

public:
    explicit CompositorClient(NonnullOwnPtr<IPC::Transport>);

    pid_t pid() const { return m_child_identity.pid; }
    void set_child_identity(ChildIdentity identity) { m_child_identity = identity; }

    Function<void()> on_death;
    Function<void(Optional<Gfx::GpuDeviceIdentity>, Optional<Gfx::DrmRenderNode>)> on_gpu_device_reported;
    Function<void(Compositing::ScreenshotRequestId, Optional<Gfx::ShareableBitmap>)> on_screenshot_taken;
    Function<void(Compositing::Painter, String, String, Compositing::AdapterType, String, String)> on_painter_reported;

private:
    virtual void die() override;

    virtual void gpu_device_reported(Optional<Gfx::GpuDeviceIdentity>, Optional<Gfx::DrmRenderNode>) override;
    virtual void did_take_screenshot(Compositing::ScreenshotRequestId, Optional<Gfx::ShareableBitmap>) override;
    virtual void painter_reported(Compositing::Painter, String, String, Compositing::AdapterType, String, String) override;

    ChildIdentity m_child_identity;
};

}
