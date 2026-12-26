/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <LibURL/Forward.h>
#include <LibWebCommon/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Forward.h>

// The Hub's side of the webNavigation API of extensions.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation
//
// The Hub tells extensions of the navigations of the frames of tabs, as extensions see tabs, from what it knows of
// them itself: the URL of each event is the one the Hub has for the navigation or the frame's document, never one
// that a page's process sends.
namespace WebView::ExtensionWebNavigation {

// An extension loaded, which may listen to the events of navigations.
void extension_did_load(Extension const&);
void extension_did_unload(Extension const&);
void page_did_close(WebContentPage&);
// The document stopped being the active one of its navigable, or its navigable went away.
void document_did_go_away(WebContentPage const&, Web::HTML::CrossProcessId document_id);

// Whether the page that activates the new document of the navigable holds its parser start until the Hub releases it,
// which it does once the onCommitted listeners of extensions that may inject into the document returned.
bool hold_parser_start(Web::HTML::CrossProcessId operation_id, CanonicalNavigable const&, WebContentPage&, CanonicalDocument const&);
// The page answered the continuation of the operation for the navigable, which made the document active, if any.
void continuation_with_held_parser_start_did_apply(WebContentPage const&, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::CrossProcessId> active_document_id);
// A document of an extension answered an event, which is onCommitted for a held parser start if this returns true.
bool did_reply_to_commit(WebContentPage&, Web::HTML::CrossProcessId document_id, u64 token);

// The navigable opened the traversable, as for window.open() or a link whose target is a new tab.
void navigation_target_did_open(CanonicalNavigable const& source, CanonicalTraversable const& target);
// A tab that a page opened navigates or takes its first URL without a navigation, as about:blank does.
void tell_of_navigation_target(CanonicalNavigable const&, URL::URL const&);
// The view goes away.
void view_will_close(ViewImplementation const&);

// The navigable starts a navigation to the URL.
void navigation_did_start(CanonicalNavigable const&, URL::URL const&);
// The navigation of the navigable to the URL ends before it commits.
void navigation_did_fail(CanonicalNavigable const&, URL::URL const&);
// The navigable's active session history entry changed, from one with the URL. The navigable may still have the same
// document.
enum class Commit : u8 {
    // A document became active.
    NewDocument,
    // A traversal moved to another entry of the same document.
    Traversal,
    // A navigation to a fragment.
    Fragment,
    // The History API, or the Navigation API, changed the URL or the state of the entry.
    URLAndHistoryUpdate,
};
struct CommitDetails {
    // The URL is the active document's, unless an update is told of after the fact.
    Optional<URL::URL const&> url {};
    // The history step that activated the entry, whether or not it changed documents.
    Optional<Web::Bindings::NavigationType> navigation_type {};
    NavigationLoader const* loader { nullptr };
};
void navigation_did_commit(CanonicalNavigable const&, URL::URL const& previous_url, Commit, CommitDetails = {});
// The navigable's active document fired DOMContentLoaded.
void active_document_did_dispatch_dom_content_loaded(CanonicalNavigable const&);
// The navigable's active document finished loading.
void active_document_did_complete(CanonicalNavigable const&);
// The navigable's active document is its initial about:blank document, which finished loading without a navigation.
void initial_about_blank_did_complete(CanonicalNavigable const&);

// Runs webNavigation.getFrame() or webNavigation.getAllFrames() for the document of the extension, with the arguments
// as a JSON array, and answers the page.
void handle_frames_request(Extension const&, ExtensionAPIReply reply, StringView function_name, StringView arguments_json);

}
