/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <LibWebView/CaptureAuthorizer.h>

namespace Ladybird {

namespace Detail {

struct PendingCaptureRequests;

}

// The system asks the user on behalf of the process responsible for the browser: the app, or the terminal that ran it.
// The AudioServer and the CameraServer that open the devices answer to the same one.
class CaptureAuthorizerMacOS final : public WebView::CaptureAuthorizer {
public:
    CaptureAuthorizerMacOS();
    virtual ~CaptureAuthorizerMacOS() override;

    virtual WebView::CaptureAuthorization authorization(WebView::CaptureDevice) const override;
    virtual void request_authorization(WebView::CaptureDevice, Function<void(WebView::CaptureAuthorization)> on_complete) override;
    virtual void open_system_settings(WebView::CaptureDevice) override;

private:
    NonnullRefPtr<Detail::PendingCaptureRequests> const& pending_requests(WebView::CaptureDevice) const;

    NonnullRefPtr<Detail::PendingCaptureRequests> m_pending_microphone_requests;
    NonnullRefPtr<Detail::PendingCaptureRequests> m_pending_camera_requests;
};

}
