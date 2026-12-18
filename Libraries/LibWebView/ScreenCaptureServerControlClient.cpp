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

ErrorOr<IPC::TransportHandle> ScreenCaptureServerControlClient::connect_renderer()
{
    if (m_has_connected_renderer)
        return Error::from_string_literal("The ScreenCaptureServer connected its renderer already");
    if (!is_open())
        return Error::from_string_literal("The ScreenCaptureServer is gone");

    m_has_connected_renderer = true;
    auto response = send_sync_to_helper<Messages::ScreenCaptureServerControl::ConnectNewClient>(*this);
    if (!response || !response->handle().has_value())
        return Error::from_string_literal("Failed to connect to the ScreenCaptureServer");
    return response->take_handle().release_value();
}

void ScreenCaptureServerControlClient::die()
{
    if (on_death)
        on_death();
}

// What a server says after its connection closed comes from one that is gone, which its holder has forgotten.

void ScreenCaptureServerControlClient::source_selected(u64 session_id, ScreenCapture::SourceDescription source)
{
    if (is_open() && on_source_selected)
        on_source_selected(session_id, source);
}

void ScreenCaptureServerControlClient::selection_failed(u64 session_id, ScreenCapture::SelectionFailure failure)
{
    if (is_open() && on_selection_failed)
        on_selection_failed(session_id, failure);
}

void ScreenCaptureServerControlClient::session_ended(u64 session_id, ScreenCapture::SessionEndReason reason)
{
    if (is_open() && on_session_ended)
        on_session_ended(session_id, reason);
}

}
