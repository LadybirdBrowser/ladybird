/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <UI/Qt/CaptureAuthorizerMacOS.h>

#import <AVFoundation/AVFoundation.h>
#import <CoreServices/CoreServices.h>

namespace Ladybird {

using WebView::CaptureAuthorization;
using WebView::CaptureDevice;

namespace Detail {

// The answer comes back on an arbitrary queue. The callbacks that take it stay on the main thread, so only this
// atomically counted holder crosses threads.
struct PendingCaptureRequests : public AtomicRefCounted<PendingCaptureRequests> {
    Vector<Function<void(CaptureAuthorization)>> callbacks;
};

}

static AVMediaType media_type(CaptureDevice device)
{
    switch (device) {
    case CaptureDevice::Microphone:
        return AVMediaTypeAudio;
    case CaptureDevice::Camera:
        return AVMediaTypeVideo;
    }
    VERIFY_NOT_REACHED();
}

CaptureAuthorizerMacOS::CaptureAuthorizerMacOS()
    : m_pending_microphone_requests(adopt_ref(*new Detail::PendingCaptureRequests))
    , m_pending_camera_requests(adopt_ref(*new Detail::PendingCaptureRequests))
{
}

CaptureAuthorizerMacOS::~CaptureAuthorizerMacOS() = default;

NonnullRefPtr<Detail::PendingCaptureRequests> const& CaptureAuthorizerMacOS::pending_requests(CaptureDevice device) const
{
    switch (device) {
    case CaptureDevice::Microphone:
        return m_pending_microphone_requests;
    case CaptureDevice::Camera:
        return m_pending_camera_requests;
    }
    VERIFY_NOT_REACHED();
}

CaptureAuthorization CaptureAuthorizerMacOS::authorization(CaptureDevice device) const
{
    switch ([AVCaptureDevice authorizationStatusForMediaType:media_type(device)]) {
    case AVAuthorizationStatusNotDetermined:
        return CaptureAuthorization::NotDetermined;
    case AVAuthorizationStatusAuthorized:
        return CaptureAuthorization::Authorized;
    case AVAuthorizationStatusDenied:
    case AVAuthorizationStatusRestricted:
        return CaptureAuthorization::Denied;
    }
    return CaptureAuthorization::Denied;
}

void CaptureAuthorizerMacOS::request_authorization(CaptureDevice device, Function<void(CaptureAuthorization)> on_complete)
{
    // Requests made while the system is asking share its answer.
    RefPtr<Detail::PendingCaptureRequests> pending_requests = this->pending_requests(device);
    pending_requests->callbacks.append(move(on_complete));
    if (pending_requests->callbacks.size() > 1)
        return;

    RefPtr<Core::WeakEventLoopReference> event_loop = Core::EventLoop::current_weak();
    [AVCaptureDevice requestAccessForMediaType:media_type(device)
                             completionHandler:^(BOOL granted) {
                                 auto strong_event_loop = event_loop->take();
                                 if (!strong_event_loop)
                                     return;
                                 auto authorization = granted ? CaptureAuthorization::Authorized : CaptureAuthorization::Denied;
                                 strong_event_loop->deferred_invoke([pending_requests, authorization] {
                                     auto callbacks = move(pending_requests->callbacks);
                                     for (auto& callback : callbacks)
                                         callback(authorization);
                                 });
                             }];
}

static NSString* privacy_settings_url(CaptureDevice device)
{
    switch (device) {
    case CaptureDevice::Microphone:
        return @"x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
    case CaptureDevice::Camera:
        return @"x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";
    }
    VERIFY_NOT_REACHED();
}

void CaptureAuthorizerMacOS::open_system_settings(CaptureDevice device)
{
    auto* url = [NSURL URLWithString:privacy_settings_url(device)];
    LSOpenCFURLRef((__bridge CFURLRef)url, nullptr);
}

}
