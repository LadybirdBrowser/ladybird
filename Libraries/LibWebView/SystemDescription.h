/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/Platform.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <LibWebView/Export.h>

namespace WebView {

enum class InstallMethod : u8 {
    AppBundle,
    AppImage,
    DEB,
    Flatpak,
    Installer,
    Manual,
    Pacman,
    RPM,
};

enum class InstallationScope : u8 {
    AllUsers,
    CurrentUser,
};

// Whether the running browser was installed as a package of the system's own kind.
WEBVIEW_API bool is_installed_as_native_package();
// Whether the system updates a browser installed this way from a repository.
WEBVIEW_API bool updates_from_repository(InstallMethod);

WEBVIEW_API Optional<InstallationScope> scope_of_installation();
WEBVIEW_API Optional<ByteString> path_of_replaceable_appimage();

#if defined(AK_OS_WINDOWS)
Optional<String> current_windows_version();
#endif

// What a report says of the system it came from: the kind of installation it is, and nothing that tells one
// installation apart from another of the same kind. Each line names a field and its value.
WEBVIEW_API String describe_system_for_report();

// Only the process that runs the UI toolkit can describe it.
WEBVIEW_API void set_ui_toolkit_for_reports(String toolkit, String version, String platform);

}
