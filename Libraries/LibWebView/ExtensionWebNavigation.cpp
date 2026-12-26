/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibURL/URL.h>
#include <LibWebCommon/Bindings/NavigationType.h>
#include <LibWebCommon/WebExtensions/DocumentId.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionWebNavigation {

// NB: Extensions stay loaded until the browser exits.
static bool s_an_extension_uses_web_navigation = false;

void extension_did_load(Extension const& extension)
{
    if (extension.uses_web_navigation())
        s_an_extension_uses_web_navigation = true;
}

// The longest that the parser start of an active document waits for the onCommitted listeners of extensions. A
// navigation must never wait on an extension for ever, so this bounds the wait for one that does not answer; the
// listeners of an extension that works answer long before.
// NB: This is also all that ends the wait for an extension whose process stopped responding. Under test, nothing waits
//     for it, so that no result depends on how fast a listener answers.
static constexpr auto parser_start_hold_cap = AK::Duration::from_milliseconds(500);
// The most parser starts that the Hub holds for one page at a time, past which a new document of the page is not held.
static constexpr size_t max_held_parser_starts_per_page = 64;

// The parser start of a new document that the Hub holds until the onCommitted listeners that see its navigation
// returned, so that the scripts that they inject run before those of the page.
// NB: Each record ends by release_parser_start(), which sends the release, or with its page. Its cap runs from its
//     creation, so no record outlives it, also when the page never answers the continuation, as for a frame that
//     was removed. The page's answer to the continuation releases each record of it that did not become active, on
//     every path. A release that reaches the page before the document became active cancels the hold there. A
//     recipient is waited for only while its document is active.
struct HeldParserStart {
    // The token of the event, which the documents of extensions answer once their listeners returned.
    u64 token { 0 };
    // The page that activates the document, to which the injections into it go too.
    NonnullRefPtr<WebContentPage> page;
    Web::HTML::CrossProcessId operation_id;
    Web::HTML::CrossProcessId navigable_id;
    Web::HTML::CrossProcessId document_id;
    // The URL of the document that the held document inherits its origin from, if it does.
    Optional<URL::URL> principal_url;
    // Whether the document became active, and the listeners got the event.
    bool is_active { false };
    struct Recipient {
        WebContentPage const* page { nullptr };
        u64 extension_load_serial { 0 };
    };
    HashMap<Web::HTML::CrossProcessId, Recipient> awaited_recipients;
    RefPtr<Core::Timer> cap;
};

// The loads of extensions, by their serials, whose listeners did not answer before the cap ended a hold. Their
// listeners are not waited for until one of their documents answers an event within the cap.
static HashTable<u64>& extensions_not_awaited()
{
    static NeverDestroyed<HashTable<u64>> extensions;
    return *extensions;
}

// The answer that a document of an extension that is not waited for owes to an event, which, if it comes within the
// cap, has its listeners waited for again.
// NB: The hold does not wait for it, so it is kept apart from the hold, which may be released before it comes.
struct ReplyNotAwaited {
    u64 token { 0 };
    Web::HTML::CrossProcessId document_id;
    WebContentPage const* page { nullptr };
    u64 extension_load_serial { 0 };
    MonotonicTime deadline;
};
// The most answers that are not waited for that the Hub keeps at a time, past which a new one is not kept.
static constexpr size_t max_replies_not_awaited = 64;

static Vector<ReplyNotAwaited>& replies_not_awaited()
{
    static NeverDestroyed<Vector<ReplyNotAwaited>> replies;
    return *replies;
}

static void expect_reply_not_awaited(u64 token, Web::HTML::CrossProcessId document_id, WebContentPage const& page, u64 extension_load_serial)
{
    auto now = MonotonicTime::now();
    replies_not_awaited().remove_all_matching([&](auto const& reply) { return reply.deadline < now; });
    if (replies_not_awaited().size() < max_replies_not_awaited)
        replies_not_awaited().append({ token, document_id, &page, extension_load_serial, now + parser_start_hold_cap });
}

static HashMap<u64, HeldParserStart>& held_parser_starts()
{
    static NeverDestroyed<HashMap<u64, HeldParserStart>> holds;
    return *holds;
}

// NB: A release for a document that went away, or did not become active, does nothing.
static void release_parser_start(u64 token)
{
    auto hold = held_parser_starts().take(token);
    if (hold.has_value() && hold->page->is_open())
        hold->page->async_release_held_parser_start(hold->navigable_id, hold->document_id);
}

static void release_parser_starts_awaiting_nothing()
{
    Vector<u64> tokens;
    for (auto const& [token, hold] : held_parser_starts()) {
        if (hold.is_active && hold.awaited_recipients.is_empty())
            tokens.append(token);
    }
    for (auto token : tokens)
        release_parser_start(token);
}

void extension_did_unload(Extension const& extension)
{
    extensions_not_awaited().remove(extension.load_serial());
    auto is_of_extension = [&](auto, auto const& recipient) { return recipient.extension_load_serial == extension.load_serial(); };
    for (auto& [token, hold] : held_parser_starts())
        hold.awaited_recipients.remove_all_matching(is_of_extension);
    replies_not_awaited().remove_all_matching([&](auto const& reply) { return reply.extension_load_serial == extension.load_serial(); });
    release_parser_starts_awaiting_nothing();
}

void page_did_close(WebContentPage& page)
{
    replies_not_awaited().remove_all_matching([&](auto const& reply) { return reply.page == &page; });
    if (held_parser_starts().is_empty())
        return;
    held_parser_starts().remove_all_matching([&](auto, auto const& hold) { return hold.page.ptr() == &page; });
    auto is_of_page = [&](auto, auto const& recipient) { return recipient.page == &page; };
    for (auto& [token, hold] : held_parser_starts())
        hold.awaited_recipients.remove_all_matching(is_of_page);
    release_parser_starts_awaiting_nothing();
}

void document_did_go_away(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    bool awaited_it = false;
    for (auto& [token, hold] : held_parser_starts())
        awaited_it |= hold.awaited_recipients.remove_all_matching([&](auto id, auto const& recipient) { return id == document_id && recipient.page == &page; });
    replies_not_awaited().remove_all_matching([&](auto const& reply) { return reply.document_id == document_id && reply.page == &page; });
    // NB: This runs while a navigable changes or goes away, so the releases are sent once it is done.
    if (awaited_it)
        Core::deferred_invoke([] { release_parser_starts_awaiting_nothing(); });
}

bool did_reply_to_commit(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 token)
{
    auto now = MonotonicTime::now();
    bool was_not_awaited = false;
    replies_not_awaited().remove_all_matching([&](auto const& reply) {
        if (reply.token != token || reply.document_id != document_id || reply.page != &page)
            return reply.deadline < now;
        if (reply.deadline >= now)
            extensions_not_awaited().remove(reply.extension_load_serial);
        was_not_awaited = true;
        return true;
    });
    auto hold = held_parser_starts().find(token);
    if (hold == held_parser_starts().end())
        return was_not_awaited;
    if (auto recipient = hold->value.awaited_recipients.get(document_id); recipient.has_value() && recipient->page == &page) {
        hold->value.awaited_recipients.remove(document_id);
        if (hold->value.is_active && hold->value.awaited_recipients.is_empty())
            release_parser_start(token);
    }
    return true;
}

// The tab and the frame that opened each tab, by the ID of that tab, until the tab starts its first navigation.
struct NavigationTargetSource {
    u64 tab_id { 0 };
    u64 frame_id { 0 };
};
static HashMap<u64, NavigationTargetSource>& navigation_target_sources()
{
    static NeverDestroyed<HashMap<u64, NavigationTargetSource>> sources;
    return *sources;
}

// The tab and the frames of the navigable, if it is in a tab.
static Optional<ExtensionNavigation> navigation_of(CanonicalNavigable const& navigable, URL::URL const& url)
{
    auto view = navigable.top_level_traversable().view();
    if (!view.has_value() || !ExtensionTabs::is_tab(*view))
        return {};
    ExtensionNavigation navigation;
    navigation.tab_id = view->view_id();
    navigation.is_private = view->is_private() == IsPrivate::Yes;
    navigation.frame_id = navigable.extension_frame_id();
    if (auto const* parent = navigable.parent())
        navigation.parent_frame_id = parent->extension_frame_id();
    if (auto* parent = navigable.container_document())
        navigation.parent_document_id = Web::WebExtensions::document_id_for_api(parent->id());
    navigation.url = url;
    return navigation;
}

// Sends the event to each document of an extension whose listeners see it. The documents of the extensions that may
// inject into the document whose parser start is held answer once their listeners returned.
static void fire(StringView event_name, ExtensionNavigation const& navigation, Optional<u64> held_parser_start_token = {})
{
    auto full_event_name = MUST(String::formatted("webNavigation.{}", event_name));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->uses_web_navigation() || !extension->may_run_in(navigation.is_private ? IsPrivate::Yes : IsPrivate::No))
            continue;
        Vector<Web::HTML::CrossProcessId> documents;
        HashMap<Web::HTML::CrossProcessId, NonnullRefPtr<WebContentPage>> pages;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            documents.append(document_id);
            pages.set(document_id, page); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        // NB: A listener may inject into an about:blank or about:srcdoc document through the document that it inherits
        //     its origin from, with matchAboutBlank.
        bool awaits_recipients = false;
        if (held_parser_start_token.has_value()) {
            if (auto hold = held_parser_starts().find(*held_parser_start_token); hold != held_parser_starts().end())
                awaits_recipients = extension->may_inject_into(navigation.url, hold->value.principal_url, true, navigation.tab_id);
        }
        // NB: Only an active document is waited for: one that is yet to commit may never run its listeners.
        HashTable<Web::HTML::CrossProcessId> active_documents;
        if (awaits_recipients)
            WebContentPage::for_each_extension_document(*extension, [&](WebContentPage&, Web::HTML::CrossProcessId document_id) { active_documents.set(document_id); });
        extension->for_each_web_navigation_recipient(event_name, navigation, documents, [&](Web::HTML::CrossProcessId document_id, String arguments_json) {
            auto page = pages.get(document_id);
            if (!page.has_value())
                return;
            u64 token = 0;
            // NB: The hold is looked up for each recipient, as delivering the event to another can close a page, which
            //     drops the holds of that page.
            if (awaits_recipients && active_documents.contains(document_id)) {
                if (auto hold = held_parser_starts().find(*held_parser_start_token); hold != held_parser_starts().end()) {
                    token = hold->key;
                    if (extensions_not_awaited().contains(extension->load_serial()))
                        expect_reply_not_awaited(token, document_id, **page, extension->load_serial());
                    else
                        hold->value.awaited_recipients.set(document_id, { *page, extension->load_serial() });
                }
            }
            (*page)->async_deliver_extension_event(document_id, {}, token, full_event_name, move(arguments_json));
        });
    }
}

static void fire(StringView event_name, CanonicalNavigable const& navigable, URL::URL const& url, Function<void(ExtensionNavigation&)> const& complete = {}, Optional<u64> held_parser_start_token = {})
{
    if (!s_an_extension_uses_web_navigation)
        return;
    auto navigation = navigation_of(navigable, url);
    if (!navigation.has_value())
        return;
    if (complete)
        complete(*navigation);
    // The previous document is still active before commit, and a failed navigation may never have a document.
    if (!navigation->source_tab_id.has_value() && event_name != "onBeforeNavigate"sv && event_name != "onErrorOccurred"sv)
        navigation->document_id = Web::WebExtensions::document_id_for_api(navigable.active_document().id());
    fire(event_name, *navigation, held_parser_start_token);
}

// NB: Extensions put nothing into the browser's own pages, or into those of a process that hosts a frame of an extension,
//     and need not act before their scripts run. Only those that run in private sessions put anything into theirs.
bool hold_parser_start(Web::HTML::CrossProcessId operation_id, CanonicalNavigable const& navigable, WebContentPage& page, CanonicalDocument const& document)
{
    if (!s_an_extension_uses_web_navigation)
        return false;
    if (page.client().hosted_extension_uuid().has_value() || document.is_the_browsers_own() || document.creation_url() == URL::about_error())
        return false;
    auto navigation = navigation_of(navigable, document.creation_url());
    if (!navigation.has_value())
        return false;
    auto principal_url = ExtensionContentScripts::principal_url_of(navigable, document.origin());
    auto holds = any_of(Application::extension_registry().extensions(), [&](auto const& extension) {
        if (!extension->uses_web_navigation() || !extension->may_run_in(page.client().is_private()))
            return false;
        Vector<Web::HTML::CrossProcessId> documents;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage&, Web::HTML::CrossProcessId document_id) { documents.append(document_id); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        return extension->holds_parser_start(document.creation_url(), principal_url, navigation->tab_id, documents);
    });
    if (!holds)
        return false;
    size_t holds_of_page = 0;
    for (auto const& [token, hold] : held_parser_starts()) {
        if (hold.page.ptr() == &page)
            ++holds_of_page;
    }
    if (holds_of_page >= max_held_parser_starts_per_page)
        return false;
    auto token = Extension::allocate_event_token();
    auto cap = Core::Timer::create_single_shot(parser_start_hold_cap, [token] {
        // NB: Releasing destroys this timer, so it happens once the timer is done.
        Core::deferred_invoke([token] {
            if (auto hold = held_parser_starts().get(token); hold.has_value()) {
                for (auto const& [document_id, recipient] : hold->awaited_recipients)
                    extensions_not_awaited().set(recipient.extension_load_serial);
            }
            release_parser_start(token);
        });
    });
    if (Application::the().web_content_options().is_test_mode == IsTestMode::No)
        cap->start();
    held_parser_starts().set(token, { .token = token, .page = page, .operation_id = operation_id, .navigable_id = navigable.id(), .document_id = document.id(), .principal_url = move(principal_url), .is_active = false, .awaited_recipients = {}, .cap = move(cap) });
    return true;
}

// The held parser start of the navigable's active document, which its listeners have yet to hear of.
static Optional<u64> parser_start_held_for(CanonicalNavigable const& navigable)
{
    if (held_parser_starts().is_empty())
        return {};
    auto document_id = navigable.active_document().id();
    for (auto const& [token, hold] : held_parser_starts()) {
        if (!hold.is_active && hold.navigable_id == navigable.id() && hold.document_id == document_id)
            return token;
    }
    return {};
}

// NB: The listeners heard of the commit of the document as it became active. A document that did not become active
//     holds nothing.
void continuation_with_held_parser_start_did_apply(WebContentPage const& page, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::CrossProcessId> active_document_id)
{
    if (held_parser_starts().is_empty())
        return;
    Vector<u64> to_release;
    for (auto& [token, hold] : held_parser_starts()) {
        if (hold.is_active || hold.page.ptr() != &page || hold.operation_id != operation_id || hold.navigable_id != navigable_id)
            continue;
        if (!active_document_id.has_value() || hold.document_id != *active_document_id)
            to_release.append(token);
        else
            hold.is_active = true;
    }
    for (auto token : to_release)
        release_parser_start(token);
    release_parser_starts_awaiting_nothing();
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

void navigation_target_did_open(CanonicalNavigable const& source, CanonicalTraversable const& target)
{
    if (!s_an_extension_uses_web_navigation)
        return;
    auto source_navigation = navigation_of(source, source.active_document_url());
    auto target_view = target.view();
    if (!source_navigation.has_value() || !target_view.has_value() || !ExtensionTabs::is_tab(*target_view))
        return;
    navigation_target_sources().set(target_view->view_id(), { source_navigation->tab_id, source_navigation->frame_id });
}

void view_will_close(ViewImplementation const& view)
{
    navigation_target_sources().remove(view.view_id());
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onCreatedNavigationTarget
// NB: A tab that a page opened tells which tab opened it as it starts its first navigation, whose URL is the one that
//     the event tells of, or as its page asks to take its first URL without one, as about:blank does. The page asks
//     for that as the Hub hears of the opening, before any navigation of the tab can start.
void tell_of_navigation_target(CanonicalNavigable const& navigable, URL::URL const& url)
{
    if (!navigable.is_top_level_traversable())
        return;
    auto view = navigable.top_level_traversable().view();
    if (!view.has_value())
        return;
    auto source = navigation_target_sources().take(view->view_id());
    if (!source.has_value())
        return;
    fire("onCreatedNavigationTarget"sv, navigable, url, [&](ExtensionNavigation& navigation) {
        navigation.source_tab_id = source->tab_id;
        navigation.source_frame_id = source->frame_id;
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/onBeforeNavigate
void navigation_did_start(CanonicalNavigable const& navigable, URL::URL const& url)
{
    if (is_javascript_url_evaluation(url))
        return;
    tell_of_navigation_target(navigable, url);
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
void navigation_did_commit(CanonicalNavigable const& navigable, URL::URL const& previous_url, Commit commit, CommitDetails details)
{
    auto const& url = details.url.has_value() ? *details.url : navigable.active_document_url();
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
    auto describe_transition = [&](ExtensionNavigation& navigation) {
        navigation.is_forward_back = details.navigation_type == Web::Bindings::NavigationType::Traverse;
        navigation.is_server_redirect = details.loader && details.loader->was_redirected();
        // As in Firefox, a subframe keeps its transition type even on reload.
        if (!navigable.is_top_level_traversable())
            navigation.transition_type = "auto_subframe"sv;
        else if (details.navigation_type == Web::Bindings::NavigationType::Reload)
            navigation.transition_type = "reload"sv;
        else if (details.loader && details.loader->request().csp_navigation_type == Web::ContentSecurityPolicy::Directives::NavigationType::FormSubmission)
            navigation.transition_type = "form_submit"sv;
        else
            navigation.transition_type = "link"sv;
    };
    fire(event_name, navigable, url, move(describe_transition), commit == Commit::NewDocument ? parser_start_held_for(navigable) : Optional<u64> {});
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

// NB: The initial about:blank document of a window that window.open() makes without a URL is told of as a navigation to
//     about:blank that starts, commits and loads, so that no extension sees a load that never committed.
void initial_about_blank_did_complete(CanonicalNavigable const& navigable)
{
    fire("onBeforeNavigate"sv, navigable, navigable.active_document_url());
    navigation_did_commit(navigable, navigable.active_document_url(), Commit::NewDocument);
    active_document_did_dispatch_dom_content_loaded(navigable);
    active_document_did_complete(navigable);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getFrame
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webNavigation/getAllFrames
void handle_frames_request(Extension const& extension, ExtensionAPIReply reply, StringView function_name, StringView arguments_json)
{
    // Collect only the requested tab. With only a document ID, stop at the tab containing it. The API
    // checks the arguments and any extra constraints on the document in either case.
    Optional<u64> tab_id;
    Optional<String> document_id;
    if (auto arguments = JsonValue::from_string(arguments_json); !arguments.is_error() && arguments.value().is_array()) {
        auto const& array = arguments.value().as_array();
        if (array.size() == 1 && array[0].is_object()) {
            auto const& details = array[0].as_object();
            tab_id = details.get_u64("tabId"sv);
            if (auto id = details.get_string("documentId"sv); function_name == "getFrame"sv && id.has_value())
                document_id = *id;
        }
    }
    Vector<ExtensionFrame> frames;
    bool discarded = false;
    auto collect_frames = [&](ViewImplementation& view) {
        if (!ExtensionTabs::is_tab_of(extension, view) || !view.has_traversable())
            return IterationDecision::Continue;
        // An unloaded tab is still a valid tab ID for argument checking, but has no live
        // documents. Skip it altogether when looking up a document across all tabs.
        if (view.is_discarded()) {
            if (!tab_id.has_value())
                return IterationDecision::Continue;
            discarded = true;
        }
        return view.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
            auto id = Web::WebExtensions::document_id_for_api(navigable.active_document().id());
            if (document_id.has_value() && !document_id->bytes_as_string_view().equals_ignoring_ascii_case(id))
                return IterationDecision::Continue;
            auto frame = navigation_of(navigable, navigable.active_document_url());
            if (frame.has_value()) {
                frames.append({
                    .tab_id = frame->tab_id,
                    .frame_id = frame->frame_id,
                    .parent_frame_id = frame->parent_frame_id,
                    .document_id = move(id),
                    .parent_document_id = move(frame->parent_document_id),
                    .url = frame->url.serialize().to_byte_string(),
                    .error_occurred = shows_error_document(navigable),
                });
            }
            return document_id.has_value() ? IterationDecision::Break : IterationDecision::Continue;
        });
    };
    if (tab_id.has_value()) {
        if (auto view = ViewImplementation::find_view_by_id(*tab_id); view.has_value())
            collect_frames(*view);
    } else if (document_id.has_value() && document_id->bytes().size() == 32) {
        ViewImplementation::for_each_view(move(collect_frames));
    }
    auto answer = extension.handle_web_navigation_frames_request(function_name, arguments_json, frames);
    if (answer.kind == ExtensionAPIAnswer::Kind::Result)
        reply({}, discarded ? "null"_string : move(answer.value));
    else
        reply(move(answer.value), {});
}

}
