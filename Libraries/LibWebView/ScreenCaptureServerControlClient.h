/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibWebView/Export.h>
#include <ScreenCaptureServer/ScreenCaptureServerControlClientEndpoint.h>
#include <ScreenCaptureServer/ScreenCaptureServerControlEndpoint.h>

class ScreenCaptureServerEndpoint;

namespace WebView {

// The control plane of a renderer's ScreenCaptureServer, spoken only by the Browser, which launched it.
class WEBVIEW_API ScreenCaptureServerControlClient final
    : public IPC::ConnectionToServer<ScreenCaptureServerControlClientEndpoint, ScreenCaptureServerControlEndpoint>
    , public ScreenCaptureServerControlClientEndpoint {
    C_OBJECT_ABSTRACT(ScreenCaptureServerControlClient);

public:
    explicit ScreenCaptureServerControlClient(NonnullOwnPtr<IPC::Transport>);
    virtual ~ScreenCaptureServerControlClient() override;

    // The server takes up the one renderer it serves once in its life, and ends itself if it is handed another. So this
    // hands it the first client only, and drops every one after.
    ErrorOr<void> connect_renderer(IPC::ChannelEnd<ScreenCaptureServerEndpoint> client);

    Function<void(u64 session_id, ScreenCapture::SessionEndReason)> on_session_ended;
    // Every selection and session of the server is gone with it.
    Function<void()> on_death;

private:
    virtual void die() override;
    virtual void session_ended(u64 session_id, ScreenCapture::SessionEndReason reason) override;

    bool m_has_connected_renderer { false };
};

}
