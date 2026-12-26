/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/theme
namespace WebView::ExtensionTheme {

using ApplyTheme = Function<void(u64 window_key, String const& colors_json, String const& properties_json, Vector<Gfx::ShareableBitmap> images)>;
WEBVIEW_API void set_ui(ApplyTheme);
Vector<Gfx::ShareableBitmap> images_for(u64 window_id);

bool needs_current_window(StringView function, StringView arguments_json);
ErrorOr<Optional<String>, String> handle_request(Extension const&, Optional<u64> current_window, StringView function, StringView arguments_json);
void clear_themes_of(Extension const&);
void window_created(u64 window_id);
void window_removed(u64 window_id);

}
