/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <LibURL/URL.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionWebNavigation {

// NB: Extensions stay loaded until the browser exits.
static bool s_an_extension_uses_web_navigation = false;

void extension_did_load(Extension const& extension)
{
    if (extension.uses_web_navigation())
        s_an_extension_uses_web_navigation = true;
}

// The tab and the frames of the navigable, if it is in a tab.
static Optional<ExtensionNavigation> navigation_of(CanonicalNavigable const& navigable, URL::URL const& url)
{
    auto view = navigable.top_level_traversable().view();
    if (!view.has_value() || !ExtensionTabs::is_tab(*view))
        return {};
    ExtensionNavigation navigation;
    navigation.tab_id = view->view_id();
    navigation.frame_id = navigable.extension_frame_id();
    if (auto const* parent = navigable.parent())
        navigation.parent_frame_id = parent->extension_frame_id();
    navigation.url = url;
    return navigation;
}

// Sends the event to each document of an extension whose listeners see it.
static void fire(StringView event_name, ExtensionNavigation const& navigation)
{
    auto full_event_name = MUST(String::formatted("webNavigation.{}", event_name));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->uses_web_navigation())
            continue;
        Vector<Web::HTML::CrossProcessId> documents;
        HashMap<Web::HTML::CrossProcessId, NonnullRefPtr<WebContentPage>> pages;
        WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            documents.append(document_id);
            pages.set(document_id, page); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        extension->for_each_web_navigation_recipient(event_name, navigation, documents, [&](Web::HTML::CrossProcessId document_id, String arguments_json) {
            if (auto page = pages.get(document_id); page.has_value())
                (*page)->async_deliver_extension_event(document_id, {}, 0, full_event_name, move(arguments_json));
        });
    }
}

static void fire(StringView event_name, CanonicalNavigable const& navigable, URL::URL const& url, Function<void(ExtensionNavigation&)> const& complete = {})
{
    if (!s_an_extension_uses_web_navigation)
        return;
    auto navigation = navigation_of(navigable, url);
    if (!navigation.has_value())
        return;
    if (complete)
        complete(*navigation);
    fire(event_name, *navigation);
}

// INTEROP: The evaluation of a javascript: URL is no navigation that extensions see, as in other browsers. A document
//          that it makes is reported once it commits, with the URL that it has.
static bool is_javascript_url_evaluation(URL::URL const& url)
{
    return url.scheme() == "javascript"sv;
}

// Whether the navigable shows the page that tells of a navigation that failed, whose URL is the one that failed.
static bool shows_error_document(CanonicalNavigable const& navigable)
{
    return navigable.active_document().creation_url() == URL::about_error();
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onBeforeNavigate
void navigation_did_start(CanonicalNavigable const& navigable, URL::URL const& url)
{
    if (is_javascript_url_evaluation(url))
        return;
    fire("onBeforeNavigate"sv, navigable, url);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onErrorOccurred
void navigation_did_fail(CanonicalNavigable const& navigable, URL::URL const& url)
{
    if (is_javascript_url_evaluation(url))
        return;
    fire("onErrorOccurred"sv, navigable, url, [](ExtensionNavigation& navigation) {
        // FIXME: Tell a navigation that fails apart from one that is canceled.
        navigation.error = "net::ERR_ABORTED"sv;
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onCommitted
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onReferenceFragmentUpdated
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onHistoryStateUpdated
void navigation_did_commit(CanonicalNavigable const& navigable, URL::URL const& previous_url, Commit commit)
{
    auto const& url = navigable.active_document_url();
    StringView event_name;
    switch (commit) {
    case Commit::NewDocument:
        // NB: A navigation that failed commits the page that tells of it, which ends the navigation with an error.
        if (shows_error_document(navigable)) {
            fire("onErrorOccurred"sv, navigable, url, [](ExtensionNavigation& navigation) {
                // FIXME: Tell what made the navigation fail.
                navigation.error = "net::ERR_FAILED"sv;
            });
            return;
        }
        event_name = "onCommitted"sv;
        break;
    case Commit::Traversal:
        if (url == previous_url)
            return;
        event_name = url.equals(previous_url, URL::ExcludeFragment::Yes) ? "onReferenceFragmentUpdated"sv : "onHistoryStateUpdated"sv;
        break;
    case Commit::Fragment:
        event_name = "onReferenceFragmentUpdated"sv;
        break;
    case Commit::URLAndHistoryUpdate:
        event_name = "onHistoryStateUpdated"sv;
        break;
    }
    fire(event_name, navigable, url, [&](ExtensionNavigation& navigation) {
        // FIXME: Tell what made the navigation, as a link, the browser's UI, a reload or a form, and whether it went back
        //        or forward in history.
        navigation.transition_type = navigable.is_top_level_traversable() ? "link"sv : "auto_subframe"sv;
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onDOMContentLoaded
void active_document_did_dispatch_dom_content_loaded(CanonicalNavigable const& navigable)
{
    if (shows_error_document(navigable))
        return;
    fire("onDOMContentLoaded"sv, navigable, navigable.active_document_url());
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onCompleted
void active_document_did_complete(CanonicalNavigable const& navigable)
{
    if (shows_error_document(navigable))
        return;
    fire("onCompleted"sv, navigable, navigable.active_document_url());
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getFrame
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getAllFrames
void handle_frames_request(WebContentPage& page, Extension const& extension, Web::HTML::CrossProcessId document_id, u64 request_id, StringView function_name, StringView arguments_json)
{
    // NB: Only the frames of the tab that the details name are collected. The Hub checks the details, and finds no
    //     such tab if they name none.
    Optional<u64> tab_id;
    if (auto arguments = JsonValue::from_string(arguments_json); !arguments.is_error() && arguments.value().is_array()) {
        auto const& array = arguments.value().as_array();
        if (array.size() == 1 && array[0].is_object())
            tab_id = array[0].as_object().get_u64("tabId"sv);
    }
    Vector<ExtensionFrame> frames;
    if (auto view = tab_id.has_value() ? ViewImplementation::find_view_by_id(*tab_id) : OptionalNone {};
        view.has_value() && ExtensionTabs::is_tab(*view) && view->has_traversable()) {
        view->traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
            auto frame = navigation_of(navigable, navigable.active_document_url());
            if (frame.has_value())
                frames.append({ frame->tab_id, frame->frame_id, frame->parent_frame_id, frame->url.serialize().to_byte_string(), shows_error_document(navigable) });
            return IterationDecision::Continue;
        });
    }
    auto answer = extension.handle_web_navigation_frames_request(function_name, arguments_json, frames);
    if (answer.kind == ExtensionAPIAnswer::Kind::Result)
        page.async_deliver_extension_api_response(document_id, {}, request_id, {}, move(answer.value));
    else
        page.async_deliver_extension_api_response(document_id, {}, request_id, move(answer.value), {});
}

}
