/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/CaptureAuthorizer.h>

namespace Ladybird {

class CaptureAuthorizerWindows final : public WebView::CaptureAuthorizer {
public:
    virtual WebView::CaptureAuthorization authorization(WebView::CaptureDevice) const override;
    virtual void request_authorization(WebView::CaptureDevice, Function<void(WebView::CaptureAuthorization)> on_complete) override;
    virtual void open_system_settings(WebView::CaptureDevice) override;
};

}
