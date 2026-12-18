/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Function.h>
#include <AK/Optional.h>
#include <LibWebCommon/Permissions/Permissions.h>
#include <LibWebView/Export.h>

namespace WebView {

enum class CaptureDevice : u8 {
    Microphone,
    Camera,
};

constexpr inline Array CAPTURE_DEVICES {
    CaptureDevice::Microphone,
    CaptureDevice::Camera,
};

inline Web::Permissions::PermissionName permission_name_of(CaptureDevice device)
{
    switch (device) {
    case CaptureDevice::Microphone:
        return Web::Permissions::PermissionName::Microphone;
    case CaptureDevice::Camera:
        return Web::Permissions::PermissionName::Camera;
    }
    VERIFY_NOT_REACHED();
}

inline Optional<CaptureDevice> capture_device_of(Web::Permissions::PermissionName name)
{
    switch (name) {
    case Web::Permissions::PermissionName::Microphone:
        return CaptureDevice::Microphone;
    case Web::Permissions::PermissionName::Camera:
        return CaptureDevice::Camera;
    case Web::Permissions::PermissionName::Geolocation:
    case Web::Permissions::PermissionName::Notifications:
        return {};
    }
    VERIFY_NOT_REACHED();
}

// Whether the operating system lets the browser itself use a capture device, whatever the user allows each site.
enum class CaptureAuthorization : u8 {
    // The system asks the user the first time the browser asks it.
    NotDetermined,
    Authorized,
    Denied,
};

// The system's consent for each capture device, which the UI process gets before any site may capture from it.
class WEBVIEW_API CaptureAuthorizer {
    AK_ALLOC_WITH_KMALLOC;

public:
    virtual ~CaptureAuthorizer() = default;

    virtual CaptureAuthorization authorization(CaptureDevice) const = 0;

    // on_complete runs on the main thread, possibly before this returns.
    virtual void request_authorization(CaptureDevice, Function<void(CaptureAuthorization)> on_complete) = 0;

    // Shows the user the setting that gives the browser the device back.
    virtual void open_system_settings(CaptureDevice) = 0;
};

}
