/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebView/Forward.h>

// The Hub's side of the content scripts of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
//
// The Hub matches the content scripts of each loaded extension against the URL of each document that it has a page
// create, and gives the document the files of those that match, which the page runs in a wrapper world of the
// extension. It also has pages put scripts and style sheets into the documents that an extension has the host
// permission for, when the extension asks with tabs.executeScript() or tabs.insertCSS(). Nothing goes into the
// documents of private sessions.
//
// FIXME: Give content scripts to the initial about:blank documents of frames, which their page creates without the Hub,
//        and to the documents that a javascript: URL navigation makes, which their page also creates without the Hub,
//        though their URL is that of the document they replace.
namespace WebView::ExtensionContentScripts {

// The URL of the document that a document with the origin in the navigable inherits its origin from, if it does.
Optional<URL::URL> principal_url_of(CanonicalNavigable const&, URL::Origin const&);

// Gives the document that the population has the page create the files of the content scripts that go into it.
void add_to_population(WebContentPage&, NavigationLoader const& loader, CanonicalDocument* populated_document, Web::HTML::NavigationPopulation&);

// Whether the content scripts of the extension run in the active document of the navigable, which the page hosts, as
// they do if the manifest has them go into it, or the extension put a script into it.
bool run_in(Extension const&, WebContentPage const&, CanonicalNavigable const&);
// Whether they run in the document, which is the active document of the navigable or the one it commits next.
bool run_in(Extension const&, WebContentPage const&, CanonicalNavigable const&, CanonicalDocument const&);
bool user_scripts_run_in(Extension const&, WebContentPage const&, CanonicalDocument const&);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/executeScript
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/insertCSS
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/removeCSS
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
// Does what the action of the request of the document of the extension, which the page hosts, asks for in the frames
// of the traversable, and answers the request.
void inject(Extension const&, ExtensionAPIReply reply, CanonicalTraversable const&, ExtensionTabsAction const&);

// The documents of the page that closes do none of the injections that they did not do yet.
void page_did_close(WebContentPage&);

// The document is no longer the active document of its navigable, so the injections that await it stop waiting.
void document_did_go_away(WebContentPage const&, Web::HTML::CrossProcessId);

// The extension unloaded, so the scripts that it put into documents are no longer its content scripts, even if it loads
// again.
void extension_did_unload(Extension const&);

// Calls the callback for each active document in which the content scripts of the extension run, with the page that
// hosts it and its navigable.
void for_each_document(Extension const&, Function<void(WebContentPage&, CanonicalNavigable const&)> const&);

// The active documents in the tab that tabs.sendMessage() or tabs.connect() addresses: those with content scripts or user
// scripts of the extension, each with the ID of its context, and the extension's own, except for the sender.
void for_each_message_target(Extension const&, Web::HTML::CrossProcessId sender_document_id, CanonicalTraversable const&, ExtensionTabsAction const&, Function<void(WebContentPage&, Web::HTML::CrossProcessId, Optional<String> context_id)> const&);

}
