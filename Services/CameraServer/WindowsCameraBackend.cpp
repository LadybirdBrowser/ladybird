/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/ConditionVariable.h>
#include <AK/Mutex.h>
#include <AK/ScopeGuard.h>
#include <AK/Utf16View.h>
#include <CameraServer/WindowsCameras.h>
#include <LibCore/EventLoop.h>
#include <LibThreading/Thread.h>

#include <AK/Windows.h>
#include <initguid.h>

#include <cfgmgr32.h>
#include <ks.h>
#include <ksmedia.h>
#include <objbase.h>

namespace CameraServer {

static constexpr auto MEDIA_FOUNDATION_DEVICE_ID_PREFIX = "media-foundation:"sv;
static constexpr auto DIRECT_SHOW_DEVICE_ID_PREFIX = "direct-show:"sv;

ByteString byte_string_from_wide_string(wchar_t const* text)
{
    if (text == nullptr)
        return {};
    auto utf8 = Utf16View { reinterpret_cast<char16_t const*>(text), wcslen(text) }.to_utf8();
    if (utf8.is_error())
        return {};
    return utf8.value().to_byte_string();
}

Optional<CameraMode> select_camera_mode(ReadonlySpan<CameraMode> modes, Camera::StreamRequest const& request)
{
    auto has_no_size_preference = request.width == 0 && request.height == 0;
    auto wanted_width = has_no_size_preference ? DEFAULT_WIDTH : request.width;
    auto wanted_height = has_no_size_preference ? DEFAULT_HEIGHT : request.height;
    auto wanted_frame_rate = request.frame_rate ? request.frame_rate : DEFAULT_FRAME_RATE;

    auto covers_size = [&](CameraMode const& mode) { return mode.width >= wanted_width && mode.height >= wanted_height; };
    auto covers_frame_rate = [&](CameraMode const& mode) { return mode.frame_rate >= wanted_frame_rate; };
    auto area = [](CameraMode const& mode) { return static_cast<u64>(mode.width) * mode.height; };

    auto is_better = [&](CameraMode const& candidate, CameraMode const& best) {
        if (covers_size(candidate) != covers_size(best))
            return covers_size(candidate);
        if (area(candidate) != area(best))
            return covers_size(candidate) == (area(candidate) < area(best));
        if (covers_frame_rate(candidate) != covers_frame_rate(best))
            return covers_frame_rate(candidate);
        if (candidate.frame_rate != best.frame_rate)
            return covers_frame_rate(candidate) == (candidate.frame_rate < best.frame_rate);
        return candidate.conversion_cost < best.conversion_cost;
    };

    Optional<CameraMode> best;
    for (auto const& mode : modes) {
        if (mode.width == 0 || mode.height == 0 || mode.width > Camera::MAXIMUM_PICTURE_DIMENSION || mode.height > Camera::MAXIMUM_PICTURE_DIMENSION)
            continue;
        if (!best.has_value() || is_better(mode, *best))
            best = mode;
    }
    return best;
}

static Vector<Camera::DeviceInfo> enumerate_cameras()
{
    Vector<Camera::DeviceInfo> cameras;
    auto append = [&](StringView api, StringView device_id_prefix, ErrorOr<Vector<Camera::DeviceInfo>> found) {
        if (found.is_error()) {
            warnln("CameraServer: Unable to list the cameras of {}: {}", api, found.error());
            return;
        }
        for (auto& camera : found.value()) {
            camera.dom_device_id = ByteString::formatted("{}{}", device_id_prefix, camera.dom_device_id);
            camera.is_default = cameras.is_empty();
            cameras.append(move(camera));
        }
    };
    append("Media Foundation"sv, MEDIA_FOUNDATION_DEVICE_ID_PREFIX, media_foundation_cameras());
    append("DirectShow"sv, DIRECT_SHOW_DEVICE_ID_PREFIX, direct_show_software_cameras());
    return cameras;
}

static ErrorOr<NonnullOwnPtr<CameraStream>> open_camera(ByteString device_id, Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> listener)
{
    if (device_id.is_empty()) {
        auto cameras = enumerate_cameras();
        if (cameras.is_empty())
            return Error::from_string_literal("There is no camera");
        device_id = move(cameras.first().dom_device_id);
    }
    if (device_id.starts_with(MEDIA_FOUNDATION_DEVICE_ID_PREFIX))
        return open_media_foundation_camera(device_id.substring_view(MEDIA_FOUNDATION_DEVICE_ID_PREFIX.length()), request, move(listener));
    if (device_id.starts_with(DIRECT_SHOW_DEVICE_ID_PREFIX))
        return open_direct_show_camera(device_id.substring_view(DIRECT_SHOW_DEVICE_ID_PREFIX.length()), request, move(listener));
    return Error::from_string_literal("No such camera");
}

namespace {

class CameraThread final : public CameraStream {
public:
    CameraThread(ByteString device_id, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener)
    {
        m_thread = Threading::Thread::construct("Camera"sv, [this, device_id = move(device_id), request, listener = move(listener)]() -> intptr_t {
            keep_camera_open_until_stopped(device_id, request, listener);
            return 0;
        });
        m_thread->start();
    }

    virtual ~CameraThread() override
    {
        {
            MutexLocker locker(m_mutex);
            m_should_stop = true;
            m_stop_requested.signal();
        }
        (void)m_thread->join();
    }

private:
    void keep_camera_open_until_stopped(ByteString const& device_id, Camera::StreamRequest const& request, NonnullRefPtr<CameraStreamListener> const& listener)
    {
        if (auto result = CoInitializeEx(nullptr, COINIT_MULTITHREADED); FAILED(result)) {
            listener->ended();
            return;
        }
        ScopeGuard uninitialize_com { [] { CoUninitialize(); } };

        auto camera = open_camera(device_id, request, listener);
        if (camera.is_error()) {
            warnln("CameraServer: Unable to open a camera: {}", camera.error());
            auto is_refused_by_the_system = camera.error().is_windows_error() && camera.error().code() == E_ACCESSDENIED;
            listener->ended(is_refused_by_the_system ? Camera::CaptureFailure::Refused : Camera::CaptureFailure::DeviceUnavailable);
            return;
        }

        MutexLocker locker(m_mutex);
        m_stop_requested.wait_while([this] { return !m_should_stop; });
    }

    RefPtr<Threading::Thread> m_thread;
    Mutex m_mutex;
    ConditionVariable m_stop_requested { m_mutex };
    bool m_should_stop { false };
};

class DeviceWatch final : public AtomicRefCounted<DeviceWatch> {
public:
    Function<void(Vector<Camera::DeviceInfo>)> on_device_list;

    void report()
    {
        if (on_device_list)
            on_device_list(enumerate_cameras());
    }

    void schedule_report()
    {
        m_event_loop->deferred_invoke([self = NonnullRefPtr { *this }] { self->report(); });
    }

private:
    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop { Core::EventLoop::current_weak() };
};

class WindowsCameras final : public CameraBackend {
public:
    WindowsCameras()
    {
        if (auto result = CoInitializeEx(nullptr, COINIT_MULTITHREADED); FAILED(result))
            warnln("CameraServer: Unable to use COM: {}", Error::from_windows_error(result));
        prepare_media_foundation();
        prepare_direct_show();

        CM_NOTIFY_FILTER filter {};
        filter.cbSize = sizeof(filter);
        filter.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
        filter.u.DeviceInterface.ClassGuid = KSCATEGORY_VIDEO_CAMERA;
        if (auto result = CM_Register_Notification(&filter, m_device_watch.ptr(), camera_came_or_went, &m_notification); result != CR_SUCCESS)
            warnln("CameraServer: Unable to watch the cameras for changes: {}", Error::from_windows_error(CM_MapCrToWin32Err(result, ERROR_NOT_SUPPORTED)));
    }

    virtual ~WindowsCameras() override
    {
        if (m_notification)
            CM_Unregister_Notification(m_notification);
        m_device_watch->on_device_list = nullptr;
    }

    virtual void watch_devices(Function<void(Vector<Camera::DeviceInfo>)> on_device_list) override
    {
        m_device_watch->on_device_list = move(on_device_list);
        m_device_watch->report();
    }

    virtual ErrorOr<NonnullOwnPtr<CameraStream>> open(ByteString const& device_id, Camera::StreamRequest request, NonnullRefPtr<CameraStreamListener> listener) override
    {
        return make<CameraThread>(device_id, request, move(listener));
    }

private:
    static DWORD CALLBACK camera_came_or_went(HCMNOTIFICATION, void* context, CM_NOTIFY_ACTION action, CM_NOTIFY_EVENT_DATA*, DWORD)
    {
        if (action == CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL || action == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL)
            static_cast<DeviceWatch*>(context)->schedule_report();
        return ERROR_SUCCESS;
    }

    NonnullRefPtr<DeviceWatch> m_device_watch { adopt_ref(*new DeviceWatch) };
    HCMNOTIFICATION m_notification { nullptr };
};

}

NonnullOwnPtr<CameraBackend> create_platform_camera_backend()
{
    return make<WindowsCameras>();
}

}
