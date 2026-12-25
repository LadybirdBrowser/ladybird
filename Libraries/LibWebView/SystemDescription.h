/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <LibWebView/Export.h>

namespace WebView {

enum class InstallMethod : u8 {
    AppImage,
    DEB,
    Flatpak,
    MacOSApp,
    Pacman,
    RPM,
    Source,
    Windows,
};

// Whether the running browser was installed as a package of the system's own kind.
WEBVIEW_API bool is_installed_as_native_package();
// Whether the system updates a browser installed this way from a repository.
WEBVIEW_API bool updates_from_repository(InstallMethod);

// A line of a report about the system it came from, and the key of the field it is sent as.
struct ReportedSystemField {
    StringView name;
    StringView key;
};

inline constexpr Array reported_system_fields {
    ReportedSystemField { "Kernel release"sv, "kernel_release"sv },
    ReportedSystemField { "OS version"sv, "os_version"sv },
    ReportedSystemField { "Distribution"sv, "distribution"sv },
    ReportedSystemField { "C library"sv, "c_library"sv },
    ReportedSystemField { "Install method"sv, "install_method"sv },
    ReportedSystemField { "Package target"sv, "package_target"sv },
    ReportedSystemField { "Flatpak runtime"sv, "flatpak_runtime"sv },
    ReportedSystemField { "Container"sv, "container"sv },
    ReportedSystemField { "Virtual machine"sv, "virtual_machine"sv },
    ReportedSystemField { "Logical CPUs"sv, "logical_cpus"sv },
    ReportedSystemField { "Memory"sv, "memory"sv },
    ReportedSystemField { "Desktop"sv, "desktop"sv },
    ReportedSystemField { "Session type"sv, "session_type"sv },
    ReportedSystemField { "UI toolkit"sv, "ui_toolkit"sv },
    ReportedSystemField { "UI platform"sv, "ui_platform"sv },
};

// What a report says of the system it came from: the kind of installation it is, and nothing that tells one
// installation apart from another of the same kind. Each line names a field and its value.
WEBVIEW_API String describe_system_for_report();

// Only the process that runs the UI toolkit can describe it.
WEBVIEW_API void set_ui_toolkit_for_reports(String toolkit, String version, String platform);

}
