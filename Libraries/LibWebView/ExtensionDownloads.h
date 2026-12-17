/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/StringView.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Forward.h>

// The Hub's side of the downloads API of extensions. The file downloader of the browser fetches and writes the files,
// which the downloads list of the browser shows as any other. Where a file may go is decided in
// LibWebView/Rust/src/web_extensions/downloads.rs.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/downloads
namespace WebView::ExtensionDownloads {

void handle_request(WebContentPage&, Extension const&, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json);

// NB: The downloads that the extension started keep running, as they are the user's files, but no longer belong to it.
void extension_did_unload(String const& extension_uuid);

// The private session with the ID ended or was reset, so the extensions forget its downloads, as they hear with
// downloads.onErased.
void private_session_did_end(u64 private_session_id);

}
