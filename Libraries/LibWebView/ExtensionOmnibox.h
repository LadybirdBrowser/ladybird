/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/StringView.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/omnibox
namespace WebView::ExtensionOmnibox {

// The space is part of the shortcut. Never route a partial keyword to an extension.
inline StringView keyword_of(StringView query)
{
    auto space = query.find(' ');
    return space.has_value() ? query.substring_view(0, *space) : StringView {};
}

struct UI {
    Function<void(u64 load_serial, String const&)> set_default_suggestion;
};

WEBVIEW_API void set_ui(UI);
void set_default_suggestion(Extension&, String description);
WEBVIEW_API bool enter(ViewImplementation&, u64 load_serial, StringView query, StringView disposition);
String input_for_testing(ViewImplementation&, StringView request);

}
