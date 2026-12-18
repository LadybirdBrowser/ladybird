/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/QuickSort.h>
#include <AK/Utf16View.h>
#include <UI/Qt/DisplaySources.h>

#include <AK/Windows.h>
#include <dwmapi.h>

namespace Ladybird {

// A picker of a browser offers no more windows than a user would scroll through.
static constexpr size_t MAX_LISTED_WINDOWS = 256;

static Optional<String> string_from_wide(wchar_t const* text, size_t length)
{
    auto string = String::from_utf16_with_replacement_character(Utf16View { reinterpret_cast<char16_t const*>(text), length });
    if (string.is_error())
        return {};
    return string.release_value();
}

// The names that the system gives the monitors in its settings, such as "DELL U2720Q", by the GDI device name of the
// source that shows on each, such as "\\.\DISPLAY1".
static HashMap<String, String> friendly_monitor_names()
{
    HashMap<String, String> names;
    UINT32 path_count = 0;
    UINT32 mode_count = 0;
    if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &path_count, &mode_count) != ERROR_SUCCESS)
        return names;
    Vector<DISPLAYCONFIG_PATH_INFO> paths;
    Vector<DISPLAYCONFIG_MODE_INFO> modes;
    paths.resize(path_count);
    modes.resize(mode_count);
    if (QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &path_count, paths.data(), &mode_count, modes.data(), nullptr) != ERROR_SUCCESS)
        return names;
    paths.shrink(path_count);

    for (auto const& path : paths) {
        DISPLAYCONFIG_SOURCE_DEVICE_NAME source_name {};
        source_name.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source_name.header.size = sizeof(source_name);
        source_name.header.adapterId = path.sourceInfo.adapterId;
        source_name.header.id = path.sourceInfo.id;
        DISPLAYCONFIG_TARGET_DEVICE_NAME target_name {};
        target_name.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        target_name.header.size = sizeof(target_name);
        target_name.header.adapterId = path.targetInfo.adapterId;
        target_name.header.id = path.targetInfo.id;
        if (DisplayConfigGetDeviceInfo(&source_name.header) != ERROR_SUCCESS || DisplayConfigGetDeviceInfo(&target_name.header) != ERROR_SUCCESS)
            continue;
        auto device = string_from_wide(source_name.viewGdiDeviceName, wcsnlen(source_name.viewGdiDeviceName, CCHDEVICENAME));
        auto name = string_from_wide(target_name.monitorFriendlyDeviceName, wcsnlen(target_name.monitorFriendlyDeviceName, ARRAYSIZE(target_name.monitorFriendlyDeviceName)));
        if (device.has_value() && name.has_value() && !name->is_empty())
            names.set(device.release_value(), name.release_value());
    }
    return names;
}

struct Monitor {
    HMONITOR handle { nullptr };
    RECT rect {};
    bool is_primary { false };
    Optional<String> device_name;
};

static BOOL CALLBACK collect_monitor(HMONITOR handle, HDC, LPRECT, LPARAM monitors)
{
    MONITORINFOEXW info {};
    info.cbSize = sizeof(info);
    if (!GetMonitorInfoW(handle, &info))
        return TRUE;
    reinterpret_cast<Vector<Monitor>*>(monitors)->append({
        .handle = handle,
        .rect = info.rcMonitor,
        .is_primary = (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
        .device_name = string_from_wide(info.szDevice, wcsnlen(info.szDevice, CCHDEVICENAME)),
    });
    return TRUE;
}

// The main monitor comes first, and the others as they stand from left to right and top to bottom. Each is named as the
// system's settings name it, or by its place in this order, along with its size.
static void list_monitors(Vector<DisplaySource>& sources)
{
    Vector<Monitor> monitors;
    EnumDisplayMonitors(nullptr, nullptr, collect_monitor, reinterpret_cast<LPARAM>(&monitors));
    quick_sort(monitors, [](Monitor const& a, Monitor const& b) {
        if (a.is_primary != b.is_primary)
            return a.is_primary;
        if (a.rect.left != b.rect.left)
            return a.rect.left < b.rect.left;
        return a.rect.top < b.rect.top;
    });

    auto names = friendly_monitor_names();
    for (size_t index = 0; index < monitors.size(); ++index) {
        auto const& monitor = monitors[index];
        Optional<String> name;
        if (monitor.device_name.has_value())
            name = names.get(*monitor.device_name).copy();
        if (!name.has_value())
            name = MUST(String::formatted("Screen {}", index + 1));
        sources.append({
            .kind = ScreenCapture::SurfaceKind::Monitor,
            .native_handle = reinterpret_cast<uintptr_t>(monitor.handle),
            .label = MUST(String::formatted("{} ({}x{})", *name, monitor.rect.right - monitor.rect.left, monitor.rect.bottom - monitor.rect.top)),
        });
    }
}

// A window is offered as the taskbar and the switcher of the system offer it: one that is shown and not cloaked, such as
// a window of another virtual desktop or a suspended app is, that has a title, and that is neither a tool window nor
// another window's popup or dialog, unless it asks to be on the taskbar. The desktop itself is no window to share.
static bool is_shareable_window(HWND window)
{
    if (!IsWindowVisible(window) || window == GetShellWindow())
        return false;

    BOOL is_cloaked = FALSE;
    if (SUCCEEDED(DwmGetWindowAttribute(window, DWMWA_CLOAKED, &is_cloaked, sizeof(is_cloaked))) && is_cloaked)
        return false;

    auto extended_style = GetWindowLongPtrW(window, GWL_EXSTYLE);
    bool asks_for_taskbar = (extended_style & WS_EX_APPWINDOW) != 0;
    if ((extended_style & WS_EX_TOOLWINDOW) != 0)
        return false;
    if (!asks_for_taskbar && ((extended_style & WS_EX_NOACTIVATE) != 0 || GetWindow(window, GW_OWNER) != nullptr))
        return false;

    // NB: A minimized window keeps no size of its own, but is shown again once restored.
    RECT rect {};
    if (!IsIconic(window) && (!GetWindowRect(window, &rect) || rect.right <= rect.left || rect.bottom <= rect.top))
        return false;
    return GetWindowTextLengthW(window) > 0;
}

static BOOL CALLBACK collect_window(HWND window, LPARAM sources_pointer)
{
    auto& sources = *reinterpret_cast<Vector<DisplaySource>*>(sources_pointer);
    if (!is_shareable_window(window))
        return TRUE;

    wchar_t title[512];
    auto length = GetWindowTextW(window, title, ARRAYSIZE(title));
    if (length <= 0)
        return TRUE;
    auto label = string_from_wide(title, static_cast<size_t>(length));
    if (!label.has_value())
        return TRUE;

    sources.append({
        .kind = ScreenCapture::SurfaceKind::Window,
        .native_handle = reinterpret_cast<uintptr_t>(window),
        .label = label.release_value(),
    });
    return sources.size() < MAX_LISTED_WINDOWS ? TRUE : FALSE;
}

// Windows are listed as they are stacked, the one in front first.
Vector<DisplaySource> list_display_sources(ScreenCapture::SelectionOptions options)
{
    Vector<DisplaySource> sources;
    if (options.offer_monitors)
        list_monitors(sources);
    if (options.offer_windows) {
        Vector<DisplaySource> windows;
        EnumWindows(collect_window, reinterpret_cast<LPARAM>(&windows));
        sources.extend(move(windows));
    }
    return sources;
}

}
