/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <UI/Qt/CaptureAuthorizerWindows.h>

#include <AK/Windows.h>
#include <roapi.h>
#include <shellapi.h>
#include <windows.security.authorization.appcapabilityaccess.h>
#include <wrl/client.h>
#include <wrl/wrappers/corewrappers.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Wrappers::HStringReference;

namespace AppCapabilityAccess = ABI::Windows::Security::Authorization::AppCapabilityAccess;

static wchar_t const* capability_name_of(WebView::CaptureDevice device)
{
    switch (device) {
    case WebView::CaptureDevice::Microphone:
        return L"microphone";
    case WebView::CaptureDevice::Camera:
        return L"webcam";
    }
    VERIFY_NOT_REACHED();
}

static wchar_t const* privacy_settings_uri_of(WebView::CaptureDevice device)
{
    switch (device) {
    case WebView::CaptureDevice::Microphone:
        return L"ms-settings:privacy-microphone";
    case WebView::CaptureDevice::Camera:
        return L"ms-settings:privacy-webcam";
    }
    VERIFY_NOT_REACHED();
}

WebView::CaptureAuthorization CaptureAuthorizerWindows::authorization(WebView::CaptureDevice device) const
{
    ComPtr<AppCapabilityAccess::IAppCapabilityStatics> statics;
    if (FAILED(RoGetActivationFactory(HStringReference(RuntimeClass_Windows_Security_Authorization_AppCapabilityAccess_AppCapability).Get(), IID_PPV_ARGS(&statics))))
        return WebView::CaptureAuthorization::Authorized;

    ComPtr<AppCapabilityAccess::IAppCapability> capability;
    if (FAILED(statics->Create(HStringReference(capability_name_of(device)).Get(), &capability)))
        return WebView::CaptureAuthorization::Authorized;

    AppCapabilityAccess::AppCapabilityAccessStatus status {};
    if (FAILED(capability->CheckAccess(&status)))
        return WebView::CaptureAuthorization::Authorized;

    switch (status) {
    case AppCapabilityAccess::AppCapabilityAccessStatus_DeniedBySystem:
    case AppCapabilityAccess::AppCapabilityAccessStatus_DeniedByUser:
        return WebView::CaptureAuthorization::Denied;
    case AppCapabilityAccess::AppCapabilityAccessStatus_NotDeclaredByApp:
    case AppCapabilityAccess::AppCapabilityAccessStatus_UserPromptRequired:
    case AppCapabilityAccess::AppCapabilityAccessStatus_Allowed:
        return WebView::CaptureAuthorization::Authorized;
    }
    return WebView::CaptureAuthorization::Authorized;
}

void CaptureAuthorizerWindows::request_authorization(WebView::CaptureDevice device, Function<void(WebView::CaptureAuthorization)> on_complete)
{
    on_complete(authorization(device));
}

void CaptureAuthorizerWindows::open_system_settings(WebView::CaptureDevice device)
{
    SHELLEXECUTEINFOW execute_info {};
    execute_info.cbSize = sizeof(execute_info);
    execute_info.fMask = SEE_MASK_FLAG_NO_UI;
    execute_info.lpFile = privacy_settings_uri_of(device);
    execute_info.nShow = SW_SHOWNORMAL;
    if (!ShellExecuteExW(&execute_info))
        warnln("Unable to open the privacy settings: {}", Error::from_windows_error());
}

}
