/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/Vector.h>

namespace Web::WebExtensions {

// A file of a content script.
struct ContentScriptFile {
    // The extension URL of the file, which names the script in its errors.
    String url;
    String source;
};

// The files of the content scripts of an extension that go into a document, which the Hub chose for it, each list in
// the order of the manifest.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
struct ContentScriptsOfExtension {
    // The host of the extension's URLs, which names the wrapper world that the scripts run in.
    String extension_uuid;
    // What the API of the scripts needs from its start, as JSON.
    String api_bootstrap_json;
    // The style sheets, which go in before any DOM is built.
    Vector<ContentScriptFile> style_sheets;
    // The scripts of each value of run_at.
    Vector<ContentScriptFile> document_start_scripts;
    Vector<ContentScriptFile> document_end_scripts;
    Vector<ContentScriptFile> document_idle_scripts;
};

}
