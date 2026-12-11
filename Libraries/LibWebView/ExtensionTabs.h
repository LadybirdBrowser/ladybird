/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Forward.h>

// The Hub's side of the tabs API of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs
//
// The tabs that extensions see are the views of the browser, other than a view that is part of another view's tab, the
// background page of an extension, and the views of private sessions, of which extensions see nothing. A tab's ID is
// its view's ID. The Hub describes its tabs to each request, and does what the request asks for itself.
namespace WebView::ExtensionTabs {

// Whether extensions see the view as a tab.
bool is_tab(ViewImplementation const&);

// Runs the function of the tabs API that the document of the extension in the navigable called, with its arguments as
// a JSON array, and answers the page.
void handle_request(WebContentPage&, Extension const&, CanonicalNavigable const& sender, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json);

}
