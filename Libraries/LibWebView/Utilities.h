/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/String.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibIPC/File.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/WebView/Utilities.h>
#include <LibWebView/Forward.h>

namespace WebView {

#if defined(AK_OS_LINUX)
WEBVIEW_API Core::Handle open_helper_executable(StringView path);
#endif

WEBVIEW_API ErrorOr<Web::HTML::SelectedFile> create_selected_file(ByteString const&);

// Opens a local file a renderer asked for, read-only, once its symbolic links are resolved. Anything but a regular file
// or a directory is refused, as Core::File::open_regular_file_or_directory() refuses it, and so is a file on devfs on
// macOS, or a process information or sysfs file on Linux.
WEBVIEW_API ErrorOr<IPC::File> open_local_file_for_renderer(ByteString const& path);

// Returns the user's downloads directory, which has to be an absolute path, or an error if it does not exist.
WEBVIEW_API ErrorOr<ByteString> existing_downloads_directory();

// As above, but creates a missing directory, though not the one that it is in, whose absence is more likely a drive that
// is not mounted.
WEBVIEW_API ErrorOr<ByteString> ensure_downloads_directory();

WEBVIEW_API ErrorOr<JsonObject> read_json_file(ByteString const& path);

// Shown by the desktop for an inhibition of sleep, as "Playing audio on example.com". Any application can read it, so
// private pages leave their site out.
WEBVIEW_API ByteString sleep_inhibition_reason(StringView activity, URL::URL const&, IsPrivate);
ErrorOr<void> write_serialized_json_file(ByteString const& path, StringView json);
WEBVIEW_API ErrorOr<void> write_json_file(ByteString const& path, JsonValue const& value);

// NB: A profile database that cannot be written, as a read-only or full one, loses the change rather than stop the
//     process. Only the first failure of each database is told, so that every later change does not add to the log.
WEBVIEW_API void warn_of_store_write_failure(StringView database_name, Atomic<bool>& has_warned, ErrorOr<void> const&);

// NB: A removal that the user asked for and that failed is told each time, as nothing else tells that the entries
//     stay.
WEBVIEW_API void warn_of_store_delete_failure(StringView database_name, ErrorOr<void> const&);

}
