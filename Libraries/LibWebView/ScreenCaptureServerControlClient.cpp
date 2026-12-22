/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ScreenCaptureServerControlClient.h>

namespace WebView {

ScreenCaptureServerControlClient::ScreenCaptureServerControlClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<ScreenCaptureServerControlClientEndpoint, ScreenCaptureServerControlEndpoint>(*this, move(transport))
{
}

ScreenCaptureServerControlClient::~ScreenCaptureServerControlClient() = default;

ErrorOr<void> ScreenCaptureServerControlClient::connect_renderer(IPC::ChannelEnd<ScreenCaptureServerEndpoint> client)
{
    if (m_has_connected_renderer)
        return Error::from_string_literal("The ScreenCaptureServer connected its renderer already");
    if (!is_open())
        return Error::from_string_literal("The ScreenCaptureServer is gone");

    m_has_connected_renderer = true;
    async_connect_new_client(client, expect_helper_to_reply(*this));
    return {};
}

void ScreenCaptureServerControlClient::die()
{
    if (on_death)
        on_death();
}

// What a server says after its connection closed comes from one that is gone, which its holder has forgotten.

void ScreenCaptureServerControlClient::session_ended(u64 session_id, ScreenCapture::SessionEndReason reason)
{
    if (is_open() && on_session_ended)
        on_session_ended(session_id, reason);
}

}
