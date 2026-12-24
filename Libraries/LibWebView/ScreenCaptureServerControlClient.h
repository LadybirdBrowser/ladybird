/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/TransportHandle.h>
#include <LibWebView/Export.h>
#include <ScreenCaptureServer/ScreenCaptureServerControlClientEndpoint.h>
#include <ScreenCaptureServer/ScreenCaptureServerControlEndpoint.h>

namespace WebView {

// The control plane of a renderer's ScreenCaptureServer, spoken only by the Browser, which launched it.
class WEBVIEW_API ScreenCaptureServerControlClient final
    : public IPC::ConnectionToServer<ScreenCaptureServerControlClientEndpoint, ScreenCaptureServerControlEndpoint>
    , public ScreenCaptureServerControlClientEndpoint {
    C_OBJECT_ABSTRACT(ScreenCaptureServerControlClient);

public:
    explicit ScreenCaptureServerControlClient(NonnullOwnPtr<IPC::Transport>);
    virtual ~ScreenCaptureServerControlClient() override;

    // The server connects the one renderer it serves once in its life, and ends itself if asked again. So this asks it
    // the first time only, and fails every time after without asking.
    ErrorOr<IPC::TransportHandle> connect_renderer();

    Function<void(u64 session_id, ScreenCapture::SourceDescription const&)> on_source_selected;
    Function<void(u64 session_id, ScreenCapture::SelectionFailure)> on_selection_failed;
    Function<void(u64 session_id, ScreenCapture::SessionEndReason)> on_session_ended;
    // Every selection and session of the server is gone with it.
    Function<void()> on_death;

private:
    virtual void die() override;
    virtual void source_selected(u64 session_id, ScreenCapture::SourceDescription source) override;
    virtual void selection_failed(u64 session_id, ScreenCapture::SelectionFailure failure) override;
    virtual void session_ended(u64 session_id, ScreenCapture::SessionEndReason reason) override;

    bool m_has_connected_renderer { false };
};

}
