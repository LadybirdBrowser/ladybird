/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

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

WEBVIEW_API bool enter(ViewImplementation&, u64 load_serial, StringView query, StringView disposition);
String input_for_testing(ViewImplementation&, StringView request);

}
