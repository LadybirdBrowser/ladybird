/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Timer.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionWebRequests {

// How long a request waits for the blocking listeners of extensions, after which it goes on as they decided so far.
static constexpr auto blocking_listener_time_limit = AK::Duration::from_seconds(5);

// A request that waits for the blocking listeners of extensions, by the token of the event they got.
struct PendingDecision {
    AK_ALLOC_WITH_KMALLOC;

    PendingDecision(URL::URL url, Requests::RequestControlClient::DecideWebRequest decide)
        : url(move(url))
        , decide(move(decide))
    {
    }

    URL::URL url;
    Requests::RequestControlClient::DecideWebRequest decide;
    // The documents that did not answer yet, with the page of each.
    HashMap<Web::HTML::CrossProcessId, RefPtr<WebContentPage>> awaited_documents;
    bool cancel { false };
    Optional<URL::URL> redirect_url;
    RefPtr<Core::Timer> timer;
};

static HashMap<u64, NonnullOwnPtr<PendingDecision>>& pending_decisions()
{
    static NeverDestroyed<HashMap<u64, NonnullOwnPtr<PendingDecision>>> decisions;
    return *decisions;
}

// The longest answer of a blocking listener that the Hub reads.
static constexpr size_t max_blocking_response_length = 4 * MiB;

// NB: RequestServer asks about requests only while a listener can see them, so that no request waits for the Hub for
//     nothing.
static bool s_extensions_have_listeners = false;

bool are_observed(IsPrivate is_private)
{
    // FIXME: Let extensions run in private sessions once the user can allow them to.
    return is_private == IsPrivate::No && s_extensions_have_listeners;
}

void listeners_may_have_changed()
{
    bool have_listeners = false;
    for (auto const& extension : Application::extension_registry().extensions())
        have_listeners |= extension->has_web_request_listeners();
    if (exchange(s_extensions_have_listeners, have_listeners) == have_listeners)
        return;
    RequestServerManager::the().web_request_interception_changed();
}

// NB: The process of a page names the document that a request is for, and a compromised one could name a document of
//     an extension, whose requests the other extensions do not see. Only a process that hosts the pages of the
//     extension, or the Hub itself, names its documents.
// FIXME: Check that the document of a web page is one that the process hosts. Until then a compromised process can say
//        that its request is for another web page, which can hide the request from extensions that may not see that
//        page. Site isolation keeps such requests to the sites of the process.
// FIXME: Take the documents of extensions that the workers of their pages name.
Optional<URL::URL> document_url_of_request(int client_id, Optional<URL::URL> document_url)
{
    if (!document_url.has_value() || !URL::is_extension_scheme(document_url->scheme()))
        return document_url;
    if (auto instance = RequestServerManager::the().instance_for_client(client_id); instance && instance->has_navigation_client(client_id))
        return document_url;
    bool hosts_extension = false;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        auto const& uuid = client.hosted_extension_uuid();
        // NB: The URL comes from the process of the page, and may have no host.
        hosts_extension = uuid.has_value() && document_url->host().has_value() && document_url->serialized_host() == uuid->bytes_as_string_view();
        return IterationDecision::Break;
    });
    if (!hosts_extension)
        return {};
    return document_url;
}

static void decide(u64 token)
{
    auto decision = pending_decisions().take(token);
    if (!decision.has_value())
        return;
    auto& pending = **decision;
    pending.timer->stop();
    // NB: The documents that did not answer wait for nothing any more.
    for (auto const& [document_id, page] : pending.awaited_documents) {
        if (page->is_open())
            page->async_retire_extension_event(document_id, token);
    }
    // NB: A cancel overrides a redirect.
    pending.decide(pending.cancel, pending.cancel ? Optional<URL::URL> {} : move(pending.redirect_url));
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onBeforeRequest
void will_start_request(RefPtr<BrowsingSession> const& session, ExtensionWebRequest request, Requests::RequestControlClient::DecideWebRequest decide_request)
{
    if (!session || !are_observed(session->is_private())) {
        decide_request(false, {});
        return;
    }

    auto token = Extension::allocate_event_token();
    request.id = token;
    auto pending = make<PendingDecision>(request.url, move(decide_request));

    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->uses_web_requests())
            continue;
        Vector<Web::HTML::CrossProcessId> documents;
        HashMap<Web::HTML::CrossProcessId, NonnullRefPtr<WebContentPage>> pages;
        WebContentPage::for_each_extension_document(*extension, IsPrivate::No, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            documents.append(document_id);
            pages.set(document_id, page);
        });
        extension->for_each_web_request_recipient("onBeforeRequest"sv, request, documents, [&](Web::HTML::CrossProcessId document_id, bool blocking, String arguments_json) {
            auto page = pages.get(document_id);
            if (!page.has_value())
                return;
            // NB: A listener that only sees the request has nothing to answer.
            if (blocking)
                pending->awaited_documents.set(document_id, *page);
            (*page)->async_deliver_extension_event(document_id, blocking ? token : 0, "webRequest.onBeforeRequest"_string, move(arguments_json));
        });
    }
    // NB: Finding the recipients forgot the listeners of the documents that went away.
    listeners_may_have_changed();

    if (pending->awaited_documents.is_empty()) {
        pending->decide(false, {});
        return;
    }
    pending->timer = Core::Timer::create_single_shot(blocking_listener_time_limit, [token] {
        decide(token);
    });
    pending->timer->start();
    pending_decisions().set(token, move(pending));
}

void page_did_close(WebContentPage& page)
{
    Vector<u64> decided_tokens;
    for (auto& [token, pending] : pending_decisions()) {
        pending->awaited_documents.remove_all_matching([&](auto const&, auto const& receiver) { return receiver == &page; });
        if (pending->awaited_documents.is_empty())
            decided_tokens.append(token);
    }
    for (auto token : decided_tokens)
        decide(token);
}

// NB: A document answers each event that it got once, from the page that the event went to.
bool did_reply_to_event(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 token, bool has_response, Optional<String> const& response_json)
{
    auto it = pending_decisions().find(token);
    if (it == pending_decisions().end())
        return false;
    auto& pending = *it->value;
    auto receiver = pending.awaited_documents.get(document_id);
    if (!receiver.has_value() || *receiver != &page)
        return true;
    pending.awaited_documents.remove(document_id);

    if (has_response && response_json.has_value() && response_json->bytes().size() <= max_blocking_response_length) {
        auto response = Extension::parse_blocking_response(*response_json, pending.url);
        pending.cancel |= response.cancel;
        // NB: When listeners of several extensions redirect the request, the one that answers first decides where to.
        if (!pending.redirect_url.has_value())
            pending.redirect_url = move(response.redirect_url);
    }
    if (pending.cancel || pending.awaited_documents.is_empty())
        decide(token);
    return true;
}

}
