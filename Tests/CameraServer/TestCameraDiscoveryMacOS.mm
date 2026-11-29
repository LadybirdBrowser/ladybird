/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <CameraServer/CameraBackend.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>

#import <AVFoundation/AVFoundation.h>

TEST_CASE(the_platform_backend_reports_the_system_default_camera)
{
    Core::EventLoop loop;
    auto backend = CameraServer::create_platform_camera_backend();
    Optional<Vector<Camera::DeviceInfo>> devices;
    backend->watch_devices([&](auto list) { devices = move(list); });
    VERIFY(devices.has_value());
    auto* camera = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
    if (camera) {
        EXPECT(any_of(*devices, [&](auto const& device) {
            return device.is_default && device.label == camera.localizedName.UTF8String && !device.dom_device_id.is_empty();
        }));
    } else {
        EXPECT(devices->is_empty());
    }
}
