/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibHTTP/Cookie/Cookie.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Forward.h>

// The Hub's side of the cookies API of extensions, on the cookie jars of the sessions, of which an extension uses the
// private one only if it runs in private windows. Which cookies an extension sees is decided in
// LibWebView/Rust/src/web_extensions/cookies.rs.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/cookies
namespace WebView::ExtensionCookies {

void handle_request(WebContentPage&, Extension const&, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json);

// A cookie of the jar of a session that is as private as given changed, which fires cookies.onChanged in the pages of
// each extension that sees the cookie.
void cookie_did_change(HTTP::Cookie::Cookie const&, CookieChange, IsPrivate);

}
