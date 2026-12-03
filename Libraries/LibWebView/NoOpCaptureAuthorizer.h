/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebView/CaptureAuthorizer.h>

namespace WebView {

// The authorizer of a platform whose system has no say over capture devices, which leaves them to what the user allows
// each site.
class NoOpCaptureAuthorizer final : public CaptureAuthorizer {
public:
    virtual CaptureAuthorization authorization(CaptureDevice) const override { return CaptureAuthorization::Authorized; }
    virtual void request_authorization(CaptureDevice, Function<void(CaptureAuthorization)> on_complete) override { on_complete(CaptureAuthorization::Authorized); }
    virtual void open_system_settings(CaptureDevice) override { }
};

}
