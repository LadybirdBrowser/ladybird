/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Vector.h>

namespace Web::WebExtensions {

// The world that a content script runs in.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts#world
enum class ContentScriptWorld : u8 {
    // The extension's own wrapper world of the document, with the API of content scripts.
    Isolated,
    // The page's own world, with nothing of the extension, where the page can see and change what the script does.
    Main,
    // A wrapper world of a user script of its own, with nothing of the extension but what the API script of the user
    // scripts gives it.
    UserScript,
};

// A file of a content script.
struct ContentScriptFile {
    // The extension URL of the file, which names the script in its errors.
    String url;
    String source;
    ContentScriptWorld world;
    // The number of the registration of a user script, which names its world, and its metadata as JSON, which only the
    // first file of the user script has.
    u64 user_script_number { 0 };
    String user_script_metadata_json {};
};

// The files of the content scripts of an extension that go into a document, which the Hub chose for it, each list in
// the order of the manifest.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
struct ContentScriptsOfExtension {
    // The host of the extension's URLs, which names the wrapper world that the scripts run in.
    String extension_uuid;
    // The load of the extension that the scripts are of. The scripts of each load run in a world of their own, so that
    // those of a load that was replaced cannot use the API of the load that replaced it.
    // NB: It has no default, so that each place that makes the struct with designated initializers has to name it.
    u64 extension_load_serial;
    // What the API of the scripts needs from its start, as JSON.
    String api_bootstrap_json;
    // The style sheets of the author and of the user origin, which go in before any DOM is built.
    Vector<ContentScriptFile> style_sheets;
    Vector<ContentScriptFile> user_style_sheets;
    // The scripts of each value of run_at.
    Vector<ContentScriptFile> document_start_scripts;
    Vector<ContentScriptFile> document_end_scripts;
    Vector<ContentScriptFile> document_idle_scripts;
    // The API script of the user scripts, which runs in the extension's wrapper world once before the first of them.
    Optional<ContentScriptFile> user_script_api_script;
};

// What tabs.executeScript(), scripting.executeScript() and the like do in a document.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
enum class ContentInjectionKind : u8 {
    Script,
    InsertStyleSheet,
    // Takes out the style sheets with the same text that InsertStyleSheet put in.
    RemoveStyleSheet,
};

// When an injection happens in a document, as the run_at of content scripts tells.
enum class ContentInjectionTime : u8 {
    DocumentStart,
    DocumentEnd,
    DocumentIdle,
};

// What an injection did in a document.
enum class ContentInjectionOutcome : u8 {
    Done,
    // A script threw, or the promise that it gave was rejected.
    Threw,
    // The document went away or stopped being active before the injection.
    DocumentWentAway,
};

// A script or a style sheet that an extension puts into a document, or a style sheet that it takes out of it.
struct ContentInjection {
    ContentInjectionKind kind { ContentInjectionKind::Script };
    // As for ContentScriptsOfExtension.
    String extension_uuid;
    u64 extension_load_serial;
    String api_bootstrap_json;
    // The scripts, which run in order, or the style sheets. The URL of each names it in its errors.
    Vector<ContentScriptFile> files;
    ContentInjectionTime run_at { ContentInjectionTime::DocumentIdle };
    // Whether the style sheet is of the user origin rather than the author origin.
    bool is_user_style_sheet { false };
    // Whether the result is encoded like a message between extensions and their content scripts.
    bool clone_result { false };
};

}
