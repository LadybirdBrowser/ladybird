/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Vector.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebExtensions/ContentScripts.h>

// The renderer's side of the content scripts of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
//
// The Hub gives a document the files of the content scripts that go into it when it has the document created. The
// scripts of an extension run in the extension's wrapper world, in which the document's Window has a realm of its own,
// so that they share no object with the scripts of the page. Their style sheets go in as author style sheets.
namespace Web::WebExtensions {

// The Hub gave the document, which has its Window and its ID, and of which no script ran yet, the files of the content
// scripts that go into it.
WEB_API void document_has_content_scripts(DOM::Document&, Vector<ContentScriptsOfExtension>);

// The document became active, or its readiness changed. Runs the content scripts whose time came: those of
// "document_start" once the document is active, of "document_end" once it is interactive, and of "document_idle" once
// it is complete.
WEB_API void run_content_scripts_whose_time_came(DOM::Document&);

// What an injection did: the JSON of the result of its last script, once a promise that it gave settled, or the message
// of what a script threw. The Hub hears of each injection once, also of one whose document went away before its time
// came.
using ContentInjectionCallback = Function<void(ContentInjectionOutcome, Optional<String> result)>;

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
// Does what tabs.executeScript(), scripting.executeScript() and the like asked for in the active document, once its
// time came, and calls the callback.
WEB_API void inject_content(DOM::Document&, ContentInjection, ContentInjectionCallback);

// The load of the extension with the UUID went away. Its injections whose time did not come do nothing, and the Hub,
// which settled them already, hears nothing more of them.
WEB_API void cancel_injections(String const& extension_uuid, u64 extension_load_serial);

// The document went away or stopped being active. Its content scripts and injections whose time did not come do nothing,
// and the Hub hears of those injections.
WEB_API void document_stopped_being_active(DOM::Document&);

}
