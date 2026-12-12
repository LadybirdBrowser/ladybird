/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/CompositorClient.h>

#include <LibCore/EventLoop.h>

namespace WebView {

CompositorClient::CompositorClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<CompositorControlClientEndpoint, CompositorControlServerEndpoint>(*this, move(transport))
{
}

void CompositorClient::die()
{
    if (auto callback = move(on_death)) {
        Core::deferred_invoke([callback = move(callback)]() mutable {
            callback();
        });
    }
}

void CompositorClient::gpu_device_reported(Optional<Gfx::GpuDeviceIdentity> identity, Optional<Gfx::DrmRenderNode> render_node)
{
    if (on_gpu_device_reported)
        on_gpu_device_reported(move(identity), render_node);
}

void CompositorClient::did_take_screenshot(Compositing::ScreenshotRequestId request_id, Optional<Gfx::ShareableBitmap> screenshot)
{
    if (on_screenshot_taken)
        on_screenshot_taken(request_id, move(screenshot));
}

void CompositorClient::painter_reported(Compositing::Painter painter, String adapter_name, String backend, Compositing::AdapterType adapter_type, String driver, String driver_info)
{
    if (on_painter_reported)
        on_painter_reported(painter, move(adapter_name), move(backend), adapter_type, move(driver), move(driver_info));
}

}
