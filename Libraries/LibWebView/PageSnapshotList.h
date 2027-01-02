/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <LibURL/URL.h>
#include <LibWebView/Forward.h>

// The pages that the user saved from the debug menu, which stay until the user removes them. Each has two files in the
// cache directory of the profile: the page as its process wrote it, and what the browser process knew of it.
// NB: The second file has the key of the first. Whoever can read the profile can read these pages.
namespace WebView::PageSnapshotList {

ErrorOr<void> add(SavedPage&, URL::URL const&, Utf16String const& title);

// The newest first, with whether this build can load it.
WEBVIEW_API String to_json();

struct SnapshotToLoad {
    URL::URL url;
    NonnullRefPtr<SavedPage> page;
};
ErrorOr<SnapshotToLoad> open(StringView name);

WEBVIEW_API void remove_all();

}
