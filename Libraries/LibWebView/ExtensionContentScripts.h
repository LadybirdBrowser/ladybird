/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibWebCommon/HTML/NavigationPopulationRequest.h>
#include <LibWebView/Forward.h>

// The Hub's side of the content scripts of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
//
// The Hub matches the content scripts of each loaded extension against the URL of each document that it has a page
// create, and gives the document the files of those that match, which the page runs in a wrapper world of the
// extension. Nothing goes into the documents of private sessions.
//
// FIXME: Give content scripts to the initial about:blank documents of frames, which their page creates without the Hub,
//        and to the documents that a javascript: URL navigation makes, which their page also creates without the Hub,
//        though their URL is that of the document they replace.
namespace WebView::ExtensionContentScripts {

// Gives the document that the population has the page create the files of the content scripts that go into it.
void add_to_population(WebContentPage&, CanonicalDocument const* populated_document, Web::HTML::NavigationPopulation&);

// Whether the content scripts of the extension run in the active document of the navigable, which the page hosts.
bool run_in(Extension const&, WebContentPage const&, CanonicalNavigable const&);

// Calls the callback for each active document in which the content scripts of the extension run, with the page that
// hosts it and its navigable.
void for_each_document(Extension const&, Function<void(WebContentPage&, CanonicalNavigable const&)> const&);

}
