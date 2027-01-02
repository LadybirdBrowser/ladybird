/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <AK/Queue.h>
#include <AK/QuickSort.h>
#include <AK/TemporaryChange.h>
#include <LibURL/ExtensionScheme.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/ExtensionBackgroundPage.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionWebRequests.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>
#include <RustFFI.h>

namespace WebView::ExtensionWebRequests {

using Decision = Requests::WebRequestDecision;

// The name of the event of proxy.onRequest among those of webRequest, as web_request.rs has it.
static constexpr auto proxy_event = "onProxyRequest"sv;

// A document whose blocking listeners got an event, with its page and its extension.
struct AwaitedDocument {
    RefPtr<WebContentPage> page;
    NonnullRefPtr<Extension> extension;
    // Ends the wait if the process of the page stops responding.
    RefPtr<ResponsivenessWatch> responsiveness_watch;
    // The tokens of the deliveries of the event that the document did not answer yet.
    // NB: A document gets the event once for each group of its listeners that see the same details, and answers each.
    //     Each delivery has a token of its own, as a document keeps each token that it did not answer once.
    Vector<u64> unanswered_tokens;
};

// An event of a request that waits for the blocking listeners of extensions, by the token of the event.
struct PendingEvent {
    AK_ALLOC_WITH_KMALLOC;

    PendingEvent(StringView event_name, DecisionID web_request_id, ExtensionWebRequest const& request, Function<void(Decision)> on_decided)
        : event_name(event_name)
        , web_request_id(web_request_id)
        , request_id(request.id)
        , url(request.url)
        , resource_type(request.resource_type)
        , document_url(request.document_url)
        , on_decided(move(on_decided))
    {
    }

    StringView event_name;
    // The ID of the decision that RequestServer awaits, which names one hop of a redirect chain, or 0.
    DecisionID web_request_id;
    // The ID that extensions name the request with.
    u64 request_id { 0 };
    URL::URL url;
    ByteString resource_type;
    Optional<URL::URL> document_url;
    Function<void(Decision)> on_decided;
    // The filter that RequestServer is to send the response body through, once a filter of an extension attached to
    // the request during this event.
    Optional<u64> response_body_filter_id;
    // The page, worker or navigation whose resource load waits for the event, if any, only compared, never used.
    Optional<ResourceRequesterID> requester;
    // The documents that did not answer yet.
    HashMap<Web::HTML::CrossProcessId, AwaitedDocument> awaited_documents;
    // What each answer decided, in the order of the answers, with the extension of its document, so that the answers of
    // an extension that unloads no longer count.
    struct Answer {
        NonnullRefPtr<Extension> extension;
        Decision decision;
    };
    Vector<Answer> answers;
    Decision decision;
    Optional<ExtensionWebRequest> original_request;
    Optional<Vector<HTTP::Header>> rule_headers;
    // Whether a proxy.onRequest listener went away without an answer. Nobody knows then whether the request may go out
    // directly, so it fails.
    bool has_lost_proxy_listener { false };

    void refresh_rule_headers(Extension const* unloading = nullptr)
    {
        if (original_request.has_value())
            rule_headers = Extension::evaluate_request_rules(event_name, *original_request, unloading).headers;
    }

    // NB: The request may have to go through a proxy that the extension chose, or was about to choose.
    void will_lose_proxy_listeners_of(Extension const& extension)
    {
        auto is_of_extension = [&](auto const& entry) { return entry.extension.ptr() == &extension; };
        if (event_name != proxy_event)
            return;
        if (!any_of(answers, is_of_extension) && !any_of(awaited_documents, [&](auto const& entry) { return is_of_extension(entry.value); }))
            return;
        has_lost_proxy_listener = true;
        decide_from_answers();
    }

    // INTEROP: As in other browsers, the listeners choose one after the other, and what the earlier ones chose takes the
    //          place of the proxy configuration for the later ones.
    static Requests::ProxyChoice proxy_choice_after(Requests::ProxyChoice const& earlier, Requests::ProxyChoice choice)
    {
        if (choice.ends_with_direct_connection)
            return choice;
        if (choice.proxies.is_empty())
            return earlier;
        if (!earlier.proxies.is_empty()) {
            choice.proxies.extend(earlier.proxies);
            choice.ends_with_direct_connection = earlier.ends_with_direct_connection;
            choice.falls_back_to_direct_connection = earlier.falls_back_to_direct_connection;
        } else if (choice.falls_back_to_direct_connection) {
            choice.ends_with_direct_connection = earlier.ends_with_direct_connection;
        }
        return choice;
    }

    void decide_from_answers()
    {
        decision = {};
        decision.cancel = has_lost_proxy_listener;
        // NB: Pages also close once the extensions are gone, as the browser exits.
        if (!Application::is_initialized() || !Application::has_extension_registry())
            return;
        // NB: The extension that was loaded last has the last word on the proxies, whichever answered first.
        for (auto const& extension : Application::extension_registry().extensions()) {
            for (auto const& answer : answers) {
                if (answer.extension.ptr() != extension.ptr() || !answer.decision.proxy_choice.has_value())
                    continue;
                decision.proxy_choice = decision.proxy_choice.has_value()
                    ? proxy_choice_after(*decision.proxy_choice, *answer.decision.proxy_choice)
                    : *answer.decision.proxy_choice;
            }
        }
        for (auto const& answer : answers) {
            decision.cancel |= answer.decision.cancel;
            // NB: When listeners of several extensions redirect the request, or replace its headers, the one that
            //     answers first decides.
            if (!decision.redirect_url.has_value()) {
                decision.redirect_url = answer.decision.redirect_url;
                decision.response_body = answer.decision.response_body;
                decision.response_content_type = answer.decision.response_content_type;
            }
            if (!decision.headers.has_value())
                decision.headers = answer.decision.headers;
            if (!decision.supplied_username.has_value()) {
                decision.supplied_username = answer.decision.supplied_username;
                decision.supplied_password = answer.decision.supplied_password;
            }
        }
    }
};

static HashMap<u64, NonnullOwnPtr<PendingEvent>>& pending_events()
{
    static NeverDestroyed<HashMap<u64, NonnullOwnPtr<PendingEvent>>> events;
    return *events;
}

// The token of the pending event of each delivery that was not answered yet, by the token of the delivery.
static HashMap<u64, u64>& event_tokens_of_deliveries()
{
    static NeverDestroyed<HashMap<u64, u64>> tokens;
    return *tokens;
}

// The document waits for no answer to the deliveries any more. Its page forgets them unless it went away.
static void retire_deliveries(Web::HTML::CrossProcessId document_id, AwaitedDocument const& awaited)
{
    for (auto token : awaited.unanswered_tokens) {
        event_tokens_of_deliveries().remove(token);
        if (awaited.page->is_open())
            awaited.page->async_retire_extension_event(document_id, {}, token);
    }
}

// The longest answer of a blocking listener that the Hub reads.
static constexpr size_t max_blocking_response_length = 4 * MiB;

static constexpr size_t max_request_body_url_patterns = 1024;

// NB: RequestServer asks about an event of a request only while a listener of the event exists, so that no request
//     waits for the Hub for nothing. Only the listeners of extensions that run in private sessions count for those.
static ObservedEvents& current_listened_events(IsPrivate is_private)
{
    static NeverDestroyed<ObservedEvents> events;
    static NeverDestroyed<ObservedEvents> private_events;
    return is_private == IsPrivate::Yes ? *private_events : *events;
}

// Whether any extension keeps something for its documents, which it forgets as they go away.
static bool s_extensions_keep_state_of_documents = false;

ObservedEvents observed_events(IsPrivate is_private)
{
    return current_listened_events(is_private);
}

static Vector<String>& observed_urls(IsPrivate is_private)
{
    static NeverDestroyed<Vector<String>> urls;
    static NeverDestroyed<Vector<String>> private_urls;
    return is_private == IsPrivate::Yes ? *private_urls : *urls;
}

ReadonlySpan<String> urls_that_extensions_observe(IsPrivate is_private)
{
    return observed_urls(is_private);
}

static void observed_urls_may_have_changed(IsPrivate is_private)
{
    Vector<String> urls;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (extension->may_run_in(is_private))
            urls.extend(extension->web_request_url_patterns());
    }
    quick_sort(urls);
    Vector<String> unique_urls;
    for (auto& url : urls) {
        if (unique_urls.is_empty() || unique_urls.last() != url)
            unique_urls.append(move(url));
    }
    if (unique_urls == observed_urls(is_private))
        return;
    observed_urls(is_private) = move(unique_urls);
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (client.is_private() == is_private)
            client.async_set_urls_that_extensions_observe(observed_urls(is_private));
        return IterationDecision::Continue;
    });
}

static bool listened_events_may_have_changed(IsPrivate is_private)
{
    observed_urls_may_have_changed(is_private);

    ObservedEvents listened_events;
    listened_events.observed_url_patterns = observed_urls(is_private);
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->may_run_in(is_private))
            continue;
        listened_events.before_request |= extension->has_web_request_listeners("onBeforeRequest"sv);
        listened_events.before_send_headers |= extension->has_web_request_listeners("onBeforeSendHeaders"sv);
        // NB: The events that listeners only see go out once RequestServer asks about the stage they come after.
        listened_events.before_send_headers |= extension->has_web_request_listeners("onSendHeaders"sv);
        listened_events.headers_received |= extension->has_web_request_listeners("onHeadersReceived"sv);
        for (auto event_name : { "onAuthRequired"sv, "onResponseStarted"sv })
            listened_events.headers_received |= extension->has_web_request_listeners(event_name);
        for (auto event_name : { "onBeforeRedirect"sv, "onCompleted"sv, "onErrorOccurred"sv })
            listened_events.finished |= extension->has_web_request_listeners(event_name);
        listened_events.request_body_url_patterns.extend(extension->web_request_body_url_patterns());
        listened_events.proxy_url_patterns.extend(extension->proxy_url_patterns());
    }
    // NB: Too many patterns are sent as one of all URLs, which copies more bodies to the Hub, and asks about more
    //     proxies, never fewer.
    for (auto* patterns : { &listened_events.request_body_url_patterns, &listened_events.proxy_url_patterns }) {
        quick_sort(*patterns);
        Vector<String> unique_patterns;
        for (auto& pattern : *patterns) {
            if (unique_patterns.is_empty() || unique_patterns.last() != pattern)
                unique_patterns.append(move(pattern));
        }
        if (unique_patterns.size() > max_request_body_url_patterns)
            unique_patterns = { "<all_urls>"_string };
        *patterns = move(unique_patterns);
    }
    // NB: The Hub names a request, and the requests that follow its redirects, as RequestServer asks about their start.
    //     So RequestServer asks about the start of each request for the listeners of any event.
    listened_events.before_request |= listened_events.before_send_headers || listened_events.headers_received || listened_events.finished;
    if (current_listened_events(is_private) == listened_events)
        return false;
    current_listened_events(is_private) = move(listened_events);
    return true;
}

static size_t s_listened_events_keepers = 0;

KeepListenedEvents::KeepListenedEvents()
{
    ++s_listened_events_keepers;
}

KeepListenedEvents::~KeepListenedEvents()
{
    if (--s_listened_events_keepers == 0)
        listeners_may_have_changed();
}

void listeners_may_have_changed()
{
    if (s_listened_events_keepers > 0)
        return;
    s_extensions_keep_state_of_documents = any_of(Application::extension_registry().extensions(), [](auto const& extension) {
        return extension->keeps_state_of_documents();
    });
    auto changed = listened_events_may_have_changed(IsPrivate::No);
    changed |= listened_events_may_have_changed(IsPrivate::Yes);
    if (changed)
        RequestServerManager::the().web_request_interception_changed();
}

static RefPtr<CanonicalDocument> hosted_document(int client_id, Optional<u64> page_id, Optional<u64> document_namespace_id, Optional<u64> document_local_id)
{
    if (!page_id.has_value() || !document_namespace_id.has_value() || !document_local_id.has_value())
        return {};
    Web::HTML::CrossProcessId document_id { *document_namespace_id, *document_local_id };
    RefPtr<CanonicalDocument> document;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        if (auto* page = client.page(Web::PageId { *page_id }); page && page->is_open())
            document = page->hosted_document_with_id(document_id);
        return IterationDecision::Break;
    });
    return document;
}

RequestFrame frame_of_request(int client_id, Optional<u64> page_id, Optional<u64> document_namespace_id, Optional<u64> document_local_id)
{
    if (auto instance = RequestServerManager::the().instance_for_client(client_id); instance && instance->has_navigation_client(client_id)) {
        auto frame = instance->navigation_client_frame(client_id);
        if (!frame.has_value())
            return {};
        return { frame->frame_id, frame->parent_frame_id, move(frame->document_origin), move(frame->parent_document_url) };
    }
    if (auto const* document = WorkerAgentManager::the().owner_document_of_request_server_client(client_id)) {
        if (!document->host() || !document->host()->is_open())
            return {};
        // NB: The origin of a worker may not be that of its document, as with a data: URL.
        auto frame = frame_of_document(*document->host(), document->id());
        frame.document_origin = {};
        return frame;
    }
    if (!page_id.has_value() || !document_namespace_id.has_value() || !document_local_id.has_value())
        return {};
    Web::HTML::CrossProcessId document_id { *document_namespace_id, *document_local_id };
    RequestFrame request_frame;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        if (auto* page = client.page(Web::PageId { *page_id }); page && page->is_open())
            request_frame = frame_of_document(*page, document_id);
        return IterationDecision::Break;
    });
    return request_frame;
}

RequestFrame frame_of_document(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    RequestFrame request_frame;
    page.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        auto document = navigable.document_with_id(document_id);
        if (!document || document->host() != &page)
            return IterationDecision::Continue;
        auto const* parent = navigable.parent();
        request_frame = { navigable.extension_frame_id(), parent ? static_cast<i64>(parent->extension_frame_id()) : -1, document->origin(), {}, document_id };
        return IterationDecision::Break;
    });
    return request_frame;
}

Optional<String> extension_uuid_of_background_page_request(int client_id, Optional<u64> page_id)
{
    if (!page_id.has_value())
        return {};
    Optional<String> extension_uuid;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        auto* page = client.page(Web::PageId { *page_id });
        if (!page || !page->is_open())
            return IterationDecision::Break;
        for (auto const& extension : Application::extension_registry().extensions()) {
            if (auto* background_page = extension->background_page(); background_page && background_page->is_in(page->traversable())) {
                extension_uuid = extension->uuid();
                break;
            }
        }
        return IterationDecision::Break;
    });
    return extension_uuid;
}

// The extension whose pages or workers the process of the RequestServer client runs, as the Hub placed them.
static RefPtr<Extension> extension_of_process_of_client(int client_id)
{
    RefPtr<Extension> extension;
    bool found = false;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        extension = client.hosted_extension();
        found = true;
        return IterationDecision::Break;
    });
    if (found)
        return extension;
    WorkerAgentManager::the().for_each_client([&](WebWorkerClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        // NB: A worker of an extension's origin is the extension's, wherever it runs, and so is any other worker that
        //     a process of the extension's pages runs, such as one of a data: URL.
        if (auto const* inside_settings = client.inside_settings()) {
            for (auto const& candidate : Application::extension_registry().extensions()) {
                if (candidate->base_url().origin().is_same_origin(inside_settings->origin())) {
                    extension = candidate;
                    return IterationDecision::Break;
                }
            }
        }
        if (auto* host = client.host())
            extension = host->hosted_extension();
        return IterationDecision::Break;
    });
    return extension;
}

RefPtr<Extension> extension_of_client(int client_id)
{
    return extension_of_process_of_client(client_id);
}

Optional<RequestServerClientConnection> connect_for_host_permission(RequestServerSiteBindings& bindings, URL::URL const& url)
{
    if (!bindings.client_id().has_value() || !url.scheme().is_one_of("http"sv, "https"sv))
        return {};
    auto extension = extension_of_client(*bindings.client_id());
    if (!extension || !extension->is_loaded() || !extension->has_host_permission(url))
        return {};
    auto site = URL::Site::serialize_for_partitioning(url.origin());
    auto extension_site = URL::Site::serialize_for_partitioning(extension->base_url().origin());
    if (!site.has_value() || !extension_site.has_value())
        return {};
    // NB: In a frame of another site, a page of the extension is third-party, and gets no cookies of its hosts.
    if (!bindings.is_bound_as_first_party(*extension_site))
        return {};

    auto connection = bindings.connect_for_host_permission(*site, extension_site.release_value());
    if (connection.is_error()) {
        warnln("Unable to connect an extension's process to the RequestServer for {}: {}", *site, connection.error());
        return {};
    }
    return connection.release_value();
}

// NB: The Hub's own clients name the document that a request is for. A process of pages names it by the ID of a
//     document that its page hosts, and by a URL, which the Hub takes only if it has the origin of that document: the
//     URL may have changed since the document was created, but its origin did not.
Optional<URL::URL> document_url_of_request(int client_id, Optional<u64> page_id, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<URL::URL> document_url)
{
    if (document_url.has_value()) {
        auto session = Application::the().session_for_request_server_client(client_id);
        (void)rebind_blob_url_entry_named_by_process(session ? session->blob_url_store.ptr() : nullptr, *document_url, [](auto const&) { return false; });
    }
    if (auto instance = RequestServerManager::the().instance_for_client(client_id); instance && instance->has_navigation_client(client_id)) {
        if (document_url.has_value() && document_url->scheme() == "about"sv) {
            if (auto frame = instance->navigation_client_frame(client_id); frame.has_value() && frame->inherited_url.has_value())
                return move(frame->inherited_url);
        }
        return document_url;
    }
    if (auto document = hosted_document(client_id, page_id, document_namespace_id, document_local_id)) {
        if (document_url.has_value() && document_url->origin().is_same_origin(document->origin()))
            return document_url;
        return document->creation_url();
    }
    // NB: A request of a worker has no document that the Hub knows, nor has one of a document that went away. The
    //     requests of a process of an extension are always its own business, whatever URL the process names, so they
    //     are of a page of that extension.
    if (auto extension = extension_of_process_of_client(client_id)) {
        if (document_url.has_value() && document_url->origin().is_same_origin(extension->base_url().origin()))
            return document_url;
        return extension->base_url();
    }
    // NB: The URL that any other process names may only hide the request from extensions that may not see that URL, so
    //     the Hub takes no URL of an extension from it.
    if (!document_url.has_value() || URL::is_extension_scheme(document_url->scheme()))
        return {};
    return document_url;
}

static void stop_awaiting(Function<bool(Web::HTML::CrossProcessId, AwaitedDocument const&)> const& went_away, Extension const* unloaded_extension = nullptr);

// A filter of webRequest.filterResponseData(), as the Hub reaches the document of its extension. The Hub passes the
// response bodies through the filters in web_extensions/response_filters.rs, by the ID that it gave each.
struct ResponseFilterPeer {
    NonnullRefPtr<WebContentPage> page;
    Web::HTML::CrossProcessId document_id;
    // The ID that the document gave the filter.
    u64 filter_id { 0 };
    NonnullRefPtr<Extension> extension;
    // The request, which the extension must keep the access to.
    URL::URL url;
    ByteString resource_type;
    Optional<URL::URL> document_url;
    // Ends the filter if the process of the page stops responding.
    NonnullRefPtr<ResponsivenessWatch> responsiveness_watch;
};

static HashMap<u64, ResponseFilterPeer>& response_filter_peers()
{
    static NeverDestroyed<HashMap<u64, ResponseFilterPeer>> peers;
    return *peers;
}

static HashMap<u64, WeakPtr<Requests::RequestControlClient>>& request_server_control_clients()
{
    static NeverDestroyed<HashMap<u64, WeakPtr<Requests::RequestControlClient>>> clients;
    return *clients;
}

static FFI::FfiBytes bytes_of(ReadonlyBytes bytes)
{
    return { bytes.data(), bytes.size() };
}

static void deliver_to_response_filter(void*, u64 link, FFI::FfiBytes data)
{
    auto peer = response_filter_peers().get(link);
    if (peer.has_value() && peer->page->is_open())
        peer->page->async_deliver_extension_response_filter_data(peer->document_id, peer->filter_id, ReadonlyBytes { data.data, data.length });
}

static void end_response_filter(void*, u64 link, FFI::FfiBytes error)
{
    auto peer = response_filter_peers().get(link);
    if (!peer.has_value() || !peer->page->is_open())
        return;
    Optional<String> error_text;
    if (error.length != 0)
        error_text = MUST(String::from_utf8(StringView { error.data, error.length }));
    peer->page->async_end_extension_response_filter(peer->document_id, peer->filter_id, move(error_text));
}

static void forget_response_filter(void*, u64 link)
{
    response_filter_peers().remove(link);
}

// NB: The commands are as response_filters.rs numbers them.
static void send_to_request_server(void*, u64 server, u64 filter, u8 command, u32 count, FFI::FfiBytes data)
{
    auto client = request_server_control_clients().get(server);
    if (!client.has_value() || !*client)
        return;
    auto& control_client = **client;
    switch (command) {
    case 1:
        control_client.async_write_filtered_response_body(filter, ReadonlyBytes { data.data, data.length });
        break;
    case 2:
        control_client.async_acknowledge_response_body_filter_data(filter, count);
        break;
    case 3:
        control_client.async_close_response_body_filter(filter);
        break;
    case 4:
        control_client.async_disconnect_response_body_filter(filter);
        break;
    default:
        break;
    }
}

static FFI::FfiResponseFilterSink const& response_filter_sink()
{
    static constexpr FFI::FfiResponseFilterSink sink {
        .ctx = nullptr,
        .deliver = deliver_to_response_filter,
        .end = end_response_filter,
        .forget = forget_response_filter,
        .to_server = send_to_request_server,
    };
    return sink;
}

// NB: As response_filters.rs numbers them.
enum class ResponseFilterDrop : u8 {
    WentAway,
    // NB: The process is still there, so its filters learn that they failed.
    NotResponding,
    PermissionRemoved,
};

// The filters end as if they disconnected, as their document, process or extension went away, their process stopped
// responding, or their extension may no longer filter the response.
static void drop_response_filters(Function<bool(ResponseFilterPeer const&)> const& went_away, ResponseFilterDrop drop = ResponseFilterDrop::WentAway)
{
    Vector<u64> links;
    for (auto const& [link, peer] : response_filter_peers()) {
        if (went_away(peer))
            links.append(link);
    }
    // NB: Pages close as the Hub exits too, when the filter state may already be gone.
    if (links.is_empty())
        return;
    FFI::web_extensions_response_filters_drop_links(links.data(), links.size(), to_underlying(drop), &response_filter_sink());
}

// NB: As in other browsers, a request waits for as long as a blocking listener takes, but no longer than its process
//     can answer at all: one that runs a script for ever cannot.
static void process_stopped_responding(WebContentClient const& process)
{
    warnln("A process of extensions does not respond, so the requests that wait for its listeners go on");
    drop_response_filters([&](auto const& peer) { return &peer.page->client() == &process; }, ResponseFilterDrop::NotResponding);
    stop_awaiting([&](auto, auto const& awaited) { return awaited.page && &awaited.page->client() == &process; });
}

static Vector<Function<void()>>& on_events_decided_for_testing()
{
    static NeverDestroyed<Vector<Function<void()>>> callbacks;
    return *callbacks;
}

static bool has_pending_event_for(URL::URL const& url)
{
    return any_of(pending_events(), [&](auto const& entry) { return entry.value->url == url; });
}

void when_no_event_waits_for_testing(URL::URL url, Function<void()> callback)
{
    if (!has_pending_event_for(url)) {
        callback();
        return;
    }
    on_events_decided_for_testing().append([url = move(url), callback = move(callback)]() mutable {
        when_no_event_waits_for_testing(move(url), move(callback));
    });
}

static Optional<NonnullOwnPtr<PendingEvent>> retire(u64 token)
{
    auto pending_event = pending_events().take(token);
    if (!pending_event.has_value())
        return {};
    for (auto& callback : exchange(on_events_decided_for_testing(), {}))
        callback();
    // NB: The documents that did not answer wait for nothing any more.
    for (auto const& [document_id, awaited] : (*pending_event)->awaited_documents)
        retire_deliveries(document_id, awaited);
    return pending_event;
}

static void decide(u64 token)
{
    auto pending_event = retire(token);
    if (!pending_event.has_value())
        return;
    auto& pending = **pending_event;
    // NB: A cancel overrides the rest.
    if (pending.decision.cancel)
        pending.decision = Decision { .cancel = true, .redirect_url = {}, .response_body = {}, .response_content_type = {}, .headers = {}, .extension_request_id = 0, .response_body_filter_id = {}, .supplied_username = {}, .supplied_password = {}, .proxy_choice = {} };
    // NB: RequestServer learns of the filter whatever the decision, so that it ends the filter of a request that does
    //     not get a response, which frees the filters of the extensions.
    pending.decision.response_body_filter_id = pending.response_body_filter_id;
    if (!pending.decision.cancel && !pending.decision.headers.has_value())
        pending.decision.headers = move(pending.rule_headers);
    pending.on_decided(move(pending.decision));
}

// The requests that RequestServer waits for the decision of the listeners on, by the ID of the decision, with the ID that
// the Hub gave each, which RequestServer learns only with the decision, and whether each finished meanwhile.
struct RequestAwaitingDecision {
    u64 id { 0 };
    bool has_finished { false };
};
static HashMap<DecisionID, RequestAwaitingDecision>& requests_awaiting_decision()
{
    static NeverDestroyed<HashMap<DecisionID, RequestAwaitingDecision>> requests;
    return *requests;
}

// An event of a request that waits until the background pages of extensions added the blocking listeners again that
// they had in their last session, or until the document that made the request is the active one of its navigable.
struct HeldDispatch {
    StringView event_name;
    ExtensionWebRequest request;
    DecisionID web_request_id;
    Function<void(Decision)> on_decided;
    Optional<ResourceRequesterID> requester;
    // Whether the event waits, or waited, for the document that made the request to become active.
    enum class Commit : u8 {
        NotAwaited,
        Awaited,
        Done,
    };
    Commit commit { Commit::NotAwaited };
};

static Vector<HeldDispatch>& held_dispatches()
{
    static NeverDestroyed<Vector<HeldDispatch>> dispatches;
    return *dispatches;
}

static Vector<Function<void()>>& on_request_held_for_testing()
{
    static NeverDestroyed<Vector<Function<void()>>> callbacks;
    return *callbacks;
}

static bool must_wait_for_start_of(Extension const& extension, StringView event_name, ExtensionWebRequest const& request)
{
    auto is_private = request.is_private ? IsPrivate::Yes : IsPrivate::No;
    return extension.may_run_in(is_private) && extension.web_request_holds_at_start(event_name, request.url, request.resource_type, is_private);
}

enum class RequestingDocument : u8 {
    WaitsForCommit,
    IsActive,
    IsGone,
};

static RequestingDocument state_of_document(Web::HTML::CrossProcessId document_id)
{
    auto state = RequestingDocument::IsGone;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (!view.has_traversable())
            return IterationDecision::Continue;
        view.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
            auto document = navigable.document_with_id(document_id);
            if (!document)
                return IterationDecision::Continue;
            state = document == &navigable.active_document() ? RequestingDocument::IsActive : RequestingDocument::WaitsForCommit;
            return IterationDecision::Break;
        });
        return state == RequestingDocument::IsGone ? IterationDecision::Continue : IterationDecision::Break;
    });
    return state;
}

// Whether the request goes on at start without the extension that it would wait for, as a background page may need the
// request to start.
static bool may_pass_at_start_of(Extension const& extension, StringView event_name, ExtensionWebRequest const& request)
{
    bool is_of_extension_page = request.document_url.has_value() && URL::is_extension_scheme(request.document_url->scheme());
    if (!is_of_extension_page && !request.background_page_extension_uuid.has_value())
        return false;
    if (event_name != proxy_event)
        return true;
    // NB: Only the extension that chooses the proxies may need its own request for that. When two extensions that do so
    //     start at once, only the one that was loaded last waits for the other, so that they do not wait for each other.
    auto uuid = request.background_page_extension_uuid.has_value() ? *request.background_page_extension_uuid : request.document_url->serialized_host();
    for (auto const& candidate : Application::extension_registry().extensions()) {
        if (candidate->uuid() == uuid)
            return candidate.ptr() == &extension || candidate->awaits_proxy_listeners();
        if (candidate.ptr() == &extension)
            return false;
    }
    return false;
}

// A document sends the preloads of its Link headers before it is active, and the Hub can learn of its other requests from
// RequestServer before the page's process says that it is. A listener that then injects a script into the tab of the
// request, or sends a message there, would reach the document that is about to go away.
static HeldDispatch::Commit commit_to_wait_for(StringView event_name, ExtensionWebRequest const& request)
{
    if (!request.document_id.has_value())
        return HeldDispatch::Commit::NotAwaited;
    auto is_private = request.is_private ? IsPrivate::Yes : IsPrivate::No;
    if (!any_of(Application::extension_registry().extensions(), [&](auto const& extension) { return (extension->may_run_in(is_private) && extension->has_web_request_recipients(event_name, request)) || must_wait_for_start_of(*extension, event_name, request); }))
        return HeldDispatch::Commit::NotAwaited;
    // NB: The events of a document stay in order, also between its commit and the release of those that waited for it.
    for (auto const& held : held_dispatches()) {
        if (held.commit != HeldDispatch::Commit::NotAwaited && held.request.document_id == request.document_id)
            return held.commit;
    }
    return state_of_document(*request.document_id) == RequestingDocument::WaitsForCommit ? HeldDispatch::Commit::Awaited : HeldDispatch::Commit::NotAwaited;
}

// The document never became active, so no listener is told of its request, which could only reach the page that stayed.
static void end_request_of_abandoned_document(HeldDispatch held)
{
    auto awaiting = requests_awaiting_decision().find(held.web_request_id);
    if (awaiting == requests_awaiting_decision().end())
        return;
    awaiting->value.has_finished = true;
    Decision decision;
    decision.cancel = true;
    held.on_decided(move(decision));
}

bool is_holding_request_for(Extension const& extension)
{
    return any_of(held_dispatches(), [&](auto const& held) { return must_wait_for_start_of(extension, held.event_name, held.request); });
}

void when_request_held_for_testing(Function<void()> callback)
{
    if (any_of(Application::extension_registry().extensions(), [](auto const& extension) { return is_holding_request_for(*extension); })) {
        callback();
        return;
    }
    on_request_held_for_testing().append(move(callback));
}

static void dispatch(StringView event_name, ExtensionWebRequest const& request, DecisionID web_request_id, Optional<ResourceRequesterID> requester, Function<void(Decision)> on_decided);
void hold_may_have_ended()
{
    static bool is_releasing = false;
    if (is_releasing || held_dispatches().is_empty())
        return;
    TemporaryChange releasing { is_releasing, true };
    // NB: An event that a listener of the last session still matches is held again.
    for (auto& held : exchange(held_dispatches(), {})) {
        if (held.commit == HeldDispatch::Commit::Awaited && state_of_document(*held.request.document_id) == RequestingDocument::IsGone) {
            end_request_of_abandoned_document(move(held));
            continue;
        }
        dispatch(held.event_name, held.request, held.web_request_id, held.requester, move(held.on_decided));
    }
}

// Sends the event of the request to the webRequest listeners of each extension that it matches, and calls on_decided
// with what the blocking ones decided, once they all answered.
// NB: As in other browsers, a request waits for as long as a listener takes to answer, for extensions hold requests on
//     purpose, such as until their filters are ready. It goes on once the document of the listener goes away.
// web_request_id: the decision that RequestServer awaits, if any.
static void dispatch(StringView event_name, ExtensionWebRequest const& request, DecisionID web_request_id, Optional<ResourceRequesterID> requester, Function<void(Decision)> on_decided)
{
    if (auto commit = commit_to_wait_for(event_name, request); commit != HeldDispatch::Commit::NotAwaited) {
        held_dispatches().append({ event_name, request, web_request_id, move(on_decided), requester, commit });
        return;
    }

    // NB: As other browsers do, the request waits at start until the background page of each extension that had a
    //     blocking listener for it in its last session added its listeners again, or failed to.
    auto is_private = request.is_private ? IsPrivate::Yes : IsPrivate::No;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!must_wait_for_start_of(*extension, event_name, request) || may_pass_at_start_of(*extension, event_name, request))
            continue;
        auto* background_page = extension->background_page();
        if (event_name == proxy_event && background_page && background_page->start_has_failed()) {
            Decision decision;
            decision.cancel = true;
            on_decided(move(decision));
            return;
        }
        held_dispatches().append({ event_name, request, web_request_id, move(on_decided), requester });
        if (background_page)
            background_page->request_waits_for_start();
        for (auto& callback : exchange(on_request_held_for_testing(), {}))
            callback();
        return;
    }

    ExtensionBlockingResponse rules;
    if (event_name.is_one_of("onBeforeRequest"sv, "onBeforeSendHeaders"sv, "onHeadersReceived"sv))
        rules = Extension::evaluate_request_rules(event_name, request);
    bool decided = rules.cancel || rules.redirect_url.has_value();
    Optional<ExtensionWebRequest> modified;
    if (rules.headers.has_value()) {
        modified = request;
        if (event_name == "onBeforeSendHeaders"sv)
            modified->request_headers = *rules.headers;
        else
            modified->response_headers = *rules.headers;
    }
    auto token = Extension::allocate_event_token();
    auto pending = make<PendingEvent>(event_name, web_request_id, request, move(on_decided));
    pending->requester = requester;
    auto event_type = MUST(String::formatted("webRequest.{}", event_name));

    bool forgot_listeners = false;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->uses_web_requests() || !extension->may_run_in(is_private))
            continue;
        Vector<Web::HTML::CrossProcessId> documents;
        HashMap<Web::HTML::CrossProcessId, NonnullRefPtr<WebContentPage>> pages;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
            documents.append(document_id);
            pages.set(document_id, page); }, WebContentPage::IncludeDocumentsToCommit::Yes);
        forgot_listeners |= extension->for_each_web_request_recipient(event_name, modified.has_value() ? *modified : request, documents, [&](Web::HTML::CrossProcessId document_id, bool blocking, String arguments_json) {
            auto page = pages.get(document_id);
            if (!page.has_value())
                return;
            // NB: A listener that only sees the request has nothing to answer.
            u64 delivery_token = 0;
            if (blocking && !decided) {
                delivery_token = Extension::allocate_event_token();
                auto& awaited = pending->awaited_documents.ensure(document_id, [&] {
                    auto watch = ResponsivenessWatch::create(**page, [process = NonnullRefPtr { (*page)->client() }] { process_stopped_responding(process); });
                    return AwaitedDocument { *page, extension, move(watch), {} };
                });
                awaited.unanswered_tokens.append(delivery_token);
                event_tokens_of_deliveries().set(delivery_token, token);
            }
            // NB: The receiving process is told whether it made the request itself, as only the Hub knows who did.
            bool is_request_of_this_process = false;
            if (request.child_id_of_requester.has_value()) {
                is_request_of_this_process = *request.child_id_of_requester != 0 && *request.child_id_of_requester == (*page)->client().child_id();
            } else if (requester.has_value()) {
                (*page)->client().for_each_page([&](WebContentPage& candidate) {
                    if (candidate.resource_requester_id() != *requester)
                        return IterationDecision::Continue;
                    is_request_of_this_process = true;
                    return IterationDecision::Break;
                });
            }
            (*page)->async_deliver_extension_web_request_event(document_id, delivery_token, event_type, move(arguments_json), is_request_of_this_process);
        });
    }
    // OPTIMIZATION: Finding the recipients only changes the listeners if it forgot those of a document that went away.
    if (forgot_listeners)
        listeners_may_have_changed();

    if (pending->awaited_documents.is_empty()) {
        Decision decision;
        decision.cancel = rules.cancel;
        decision.redirect_url = move(rules.redirect_url);
        decision.headers = move(rules.headers);
        pending->on_decided(move(decision));
        return;
    }
    if (rules.headers.has_value()) {
        pending->original_request = request;
        pending->rule_headers = move(rules.headers);
    }
    pending_events().set(token, move(pending));
}

// Sends an event that listeners only see to the webRequest listeners of each extension that it matches.
static void notify(StringView event_name, ExtensionWebRequest const& request)
{
    dispatch(event_name, request, {}, {}, [](Decision) { });
}

// INTEROP: Extensions read the errors of requests as Chromium names them.
static StringView error_name(Requests::NetworkError network_error)
{
    switch (network_error) {
    case Requests::NetworkError::UnableToResolveProxy:
        return "net::ERR_PROXY_CONNECTION_FAILED"sv;
    case Requests::NetworkError::UnableToResolveHost:
        return "net::ERR_NAME_NOT_RESOLVED"sv;
    case Requests::NetworkError::UnableToConnect:
        return "net::ERR_CONNECTION_FAILED"sv;
    case Requests::NetworkError::TimeoutReached:
        return "net::ERR_TIMED_OUT"sv;
    case Requests::NetworkError::TooManyRedirects:
        return "net::ERR_TOO_MANY_REDIRECTS"sv;
    case Requests::NetworkError::SSLHandshakeFailed:
        return "net::ERR_SSL_PROTOCOL_ERROR"sv;
    case Requests::NetworkError::SSLSelfSignedCertificate:
    case Requests::NetworkError::SSLCertificateUnknownIssuer:
    case Requests::NetworkError::SSLRootCertificatesUnavailable:
        return "net::ERR_CERT_AUTHORITY_INVALID"sv;
    case Requests::NetworkError::SSLCertificateExpired:
    case Requests::NetworkError::SSLCertificateNotYetValid:
        return "net::ERR_CERT_DATE_INVALID"sv;
    case Requests::NetworkError::SSLCertificateNameMismatch:
        return "net::ERR_CERT_COMMON_NAME_INVALID"sv;
    case Requests::NetworkError::SSLVerificationFailed:
    case Requests::NetworkError::SSLCertificateInvalid:
        return "net::ERR_CERT_INVALID"sv;
    case Requests::NetworkError::ProxyCertificateInvalid:
        return "net::ERR_PROXY_CERTIFICATE_INVALID"sv;
    case Requests::NetworkError::MalformedUrl:
        return "net::ERR_INVALID_URL"sv;
    case Requests::NetworkError::IncompleteContent:
        return "net::ERR_CONTENT_LENGTH_MISMATCH"sv;
    case Requests::NetworkError::InvalidContentEncoding:
        return "net::ERR_CONTENT_DECODING_FAILED"sv;
    case Requests::NetworkError::CacheReadFailed:
        return "net::ERR_CACHE_READ_FAILURE"sv;
    case Requests::NetworkError::CanceledByEmbedder:
    case Requests::NetworkError::BlockedAsMixedContent:
    case Requests::NetworkError::BlockedByIntegrityPolicy:
    case Requests::NetworkError::BlockedByContentBlocker:
        return "net::ERR_BLOCKED_BY_CLIENT"sv;
    case Requests::NetworkError::BlockedPort:
        return "net::ERR_UNSAFE_PORT"sv;
    case Requests::NetworkError::BlockedByContentSecurityPolicy:
        return "net::ERR_BLOCKED_BY_CSP"sv;
    case Requests::NetworkError::RequestServerDied:
    case Requests::NetworkError::Unknown:
        return "net::ERR_FAILED"sv;
    }
    VERIFY_NOT_REACHED();
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onErrorOccurred
// NB: RequestServer does not report a request that a listener canceled, which fails here instead.
static void did_cancel(ExtensionWebRequest request)
{
    request.error = error_name(Requests::NetworkError::CanceledByEmbedder);
    notify("onErrorOccurred"sv, request);
}

// The URL that the response redirects to, if it is a redirect.
static Optional<URL::URL> redirect_url_of(ExtensionWebRequest const& request)
{
    // https://fetch.spec.whatwg.org/#redirect-status
    static constexpr Array redirect_statuses { 301u, 302u, 303u, 307u, 308u };
    if (!request.status_code.has_value() || !redirect_statuses.contains_slow(*request.status_code))
        return {};
    for (auto const& header : request.response_headers) {
        if (header.name.equals_ignoring_ascii_case("Location"sv))
            return URL::Parser::basic_parse(header.value, request.url);
    }
    return {};
}

// Sends the event of the request, which RequestServer asks about, and gives RequestServer the decision, with the ID that
// extensions name the request with in each of its events. The Hub gives the request that ID when it first sees it.
// The events that listeners only see follow once the decision is known: a request that a listener cancels fails here, as
// RequestServer does not report it, and the callback sends the others.
// continue_after_decision: what follows a decision that lets the request go on, which then gives RequestServer the
// decision itself.
using ContinueAfterDecision = Function<void(ExtensionWebRequest, Decision, Requests::RequestControlClient::DecideWebRequest)>;
static void dispatch_for_request_server(StringView event_name, DecisionID web_request_id, ExtensionWebRequest request, Requests::RequestControlClient::DecideWebRequest decide_request, ContinueAfterDecision continue_after_decision = {})
{
    if (request.id == 0)
        request.id = Extension::allocate_event_token();
    requests_awaiting_decision().set(web_request_id, { request.id, false });
    dispatch(event_name, request, web_request_id, {}, [web_request_id, request, decide_request = move(decide_request), continue_after_decision = move(continue_after_decision)](Decision decision) mutable {
        decision.extension_request_id = request.id;
        // NB: A request that failed or was stopped while the listeners decided had its last event already, so what they
        //     decided leads to no other event.
        auto awaiting = requests_awaiting_decision().take(web_request_id);
        if (!awaiting.has_value() || !awaiting->has_finished) {
            if (decision.cancel) {
                did_cancel(request);
            } else if (decision.response_body.has_value() && decision.redirect_url.has_value()) {
                // NB: RequestServer answers a redirect to a data: URL with its body, which the client then sees as the
                //     response of the request. The redirect is told of as RequestServer would tell of one to a URL.
                request.status_code = 307;
                request.status_line = "HTTP/1.1 307 Temporary Redirect"sv;
                request.ip = {};
                request.response_headers = { { "Location"sv, decision.redirect_url->serialize().to_byte_string() } };
                request.redirect_url = decision.redirect_url;
                notify("onBeforeRedirect"sv, request);
            } else if (continue_after_decision) {
                continue_after_decision(move(request), move(decision), move(decide_request));
                return;
            }
        }
        decide_request(decision);
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onBeforeRequest
// The child ID of the process that a RequestServer client is for, which is 0 for the Hub's own clients.
Optional<u64> child_id_of_client(int client_id)
{
    if (auto instance = RequestServerManager::the().instance_for_client(client_id); instance && instance->has_navigation_client(client_id))
        return 0;
    Optional<u64> child_id;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        child_id = client.child_id();
        return IterationDecision::Break;
    });
    if (child_id.has_value())
        return child_id;
    WorkerAgentManager::the().for_each_client([&](WebWorkerClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        child_id = client.child_id();
        return IterationDecision::Break;
    });
    return child_id;
}

// The ID that the Hub gave each request that may still redirect, by the process that made it and the random ID that it
// gave the request, which the requests that follow its redirects have too, oldest first.
struct RequestChain {
    u64 child_id { 0 };
    u64 chain_id { 0 };

    bool operator==(RequestChain const&) const = default;
};

}

template<>
struct AK::Traits<WebView::ExtensionWebRequests::RequestChain> : public AK::DefaultTraits<WebView::ExtensionWebRequests::RequestChain> {
    static unsigned hash(WebView::ExtensionWebRequests::RequestChain const& chain) { return pair_int_hash(u64_hash(chain.child_id), u64_hash(chain.chain_id)); }
};

namespace WebView::ExtensionWebRequests {

static constexpr size_t max_request_chains = 4096;
struct RequestChains {
    HashMap<RequestChain, u64> request_ids;
    Queue<RequestChain> chains;
};
static RequestChains& request_chains()
{
    static NeverDestroyed<RequestChains> chains;
    return *chains;
}

static void name_request_of_chain(ExtensionWebRequest& request, int client_id, u64 web_request_chain_id)
{
    // NB: A request that follows a redirect has the name of the request that redirected. The random ID comes from the
    //     process that makes the request, so it only names the requests of that process. The Hub makes the requests of
    //     navigations itself, also when a redirect moves the navigation to another process.
    auto child_id = child_id_of_client(client_id);
    if (web_request_chain_id != 0 && child_id.has_value()) {
        RequestChain chain { .child_id = *child_id, .chain_id = web_request_chain_id };
        auto& chains = request_chains();
        if (auto id = chains.request_ids.get(chain); id.has_value()) {
            request.id = *id;
        } else {
            request.id = Extension::allocate_event_token();
            if (chains.chains.size() >= max_request_chains)
                chains.request_ids.remove(chains.chains.dequeue());
            chains.request_ids.set(chain, request.id);
            chains.chains.enqueue(chain);
        }
    }
}

void will_start_request(RefPtr<BrowsingSession> const& session, int client_id, DecisionID web_request_id, u64 web_request_chain_id, ExtensionWebRequest request, Requests::RequestControlClient::DecideWebRequest decide_request)
{
    if (!session || !observed_events(session->is_private()).before_request) {
        decide_request({});
        return;
    }
    request.is_private = session->is_private() == IsPrivate::Yes;
    name_request_of_chain(request, client_id, web_request_chain_id);
    dispatch_for_request_server("onBeforeRequest"sv, web_request_id, move(request), move(decide_request));
}

// NB: As other browsers do, an extension sees the requests for its own files, so that it can keep pages from probing
//     for them. Only onBeforeRequest is sent, and a listener may cancel the request.
// FIXME: Send the events that follow onBeforeRequest, and follow a redirect that a listener asks for. Until then such a
//        request fails, as the listener did not want the file to load.
void will_load_extension_resource(ExtensionWebRequest request, ResourceRequesterID requester, Function<void(bool may_load)> on_decided)
{
    if (!observed_events(request.is_private ? IsPrivate::Yes : IsPrivate::No).before_request) {
        on_decided(true);
        return;
    }
    request.id = Extension::allocate_event_token();
    dispatch("onBeforeRequest"sv, request, {}, requester, [request, on_decided = move(on_decided)](Decision decision) mutable {
        if (decision.cancel || decision.redirect_url.has_value()) {
            did_cancel(request);
            on_decided(false);
            return;
        }
        on_decided(true);
    });
}

// NB: A listener may hold a resource load for as long as it likes, so the event of a load whose requester went away
//     waits for nothing any more, and what the load holds goes away with it.
void requester_did_close(ResourceRequesterID requester)
{
    held_dispatches().remove_all_matching([&](auto const& held) { return held.requester == requester; });
    Vector<u64> tokens;
    for (auto const& [token, pending] : pending_events()) {
        if (pending->requester == requester)
            tokens.append(token);
    }
    // NB: The load is gone, so nothing is told of the decision.
    for (auto token : tokens)
        (void)retire(token);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onBeforeSendHeaders
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onSendHeaders
void will_send_headers(RefPtr<BrowsingSession> const& session, DecisionID web_request_id, ExtensionWebRequest request, Requests::RequestControlClient::DecideWebRequest decide_request)
{
    if (!session || !observed_events(session->is_private()).before_send_headers) {
        decide_request({});
        return;
    }
    request.is_private = session->is_private() == IsPrivate::Yes;
    dispatch_for_request_server("onBeforeSendHeaders"sv, web_request_id, move(request), move(decide_request), [](ExtensionWebRequest request, Decision decision, auto decide_request) {
        if (decision.headers.has_value())
            request.request_headers = *decision.headers;
        notify("onSendHeaders"sv, request);
        decide_request(decision);
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/onRequest
void choose_proxy(RefPtr<BrowsingSession> const& session, int client_id, DecisionID web_request_id, u64 web_request_chain_id, ExtensionWebRequest request, Requests::RequestControlClient::DecideWebRequest decide_request)
{
    if (!session) {
        Decision decision;
        decision.cancel = true;
        decide_request(decision);
        return;
    }
    if (observed_events(session->is_private()).proxy_url_patterns.is_empty()) {
        decide_request({});
        return;
    }
    request.is_private = session->is_private() == IsPrivate::Yes;
    if (request.id == 0)
        name_request_of_chain(request, client_id, web_request_chain_id);
    dispatch_for_request_server(proxy_event, web_request_id, move(request), move(decide_request));
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/proxy/onError
static void fire_proxy_error(Extension const& extension, String const& message)
{
    JsonObject error;
    error.set("message"sv, message);
    JsonArray arguments;
    arguments.must_append(move(error));
    auto arguments_json = arguments.serialized();
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        page.async_deliver_extension_event(document_id, {}, 0, "proxy.onError"_string, arguments_json);
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onHeadersReceived
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onAuthRequired
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onResponseStarted
void headers_received(RefPtr<BrowsingSession> const& session, DecisionID web_request_id, ExtensionWebRequest request, bool takes_supplied_credentials, Requests::RequestControlClient::DecideWebRequest decide_request)
{
    if (!session || !observed_events(session->is_private()).headers_received) {
        decide_request({});
        return;
    }
    request.is_private = session->is_private() == IsPrivate::Yes;
    dispatch_for_request_server("onHeadersReceived"sv, web_request_id, move(request), move(decide_request), [web_request_id, takes_supplied_credentials](ExtensionWebRequest request, Decision decision, auto decide_request) {
        if (decision.redirect_url.has_value())
            return decide_request(decision);
        // onAuthRequired names the challenge of the server, which RequestServer answers, whatever headers the listeners
        // of onHeadersReceived gave the response.
        if (decision.headers.has_value()) {
            if (request.status_code == 401u || request.status_code == 407u)
                request.challenge_headers = move(request.response_headers);
            request.response_headers = *decision.headers;
        }
        auto response_started = [](ExtensionWebRequest const& request) {
            if (!redirect_url_of(request).has_value())
                notify("onResponseStarted"sv, request);
        };
        // NB: Only a 401 that RequestServer may send the request again for waits for the answers of the listeners. As
        //     other browsers do, no credentials answer a request that does not include credentials, such as a
        //     cross-origin fetch whose credentials mode is not "include", and the event is only told of.
        // FIXME: Let a blocking listener answer the authentication of a proxy too.
        if ((request.status_code == 401u && !takes_supplied_credentials) || request.status_code == 407u)
            notify("onAuthRequired"sv, request);
        if (request.status_code != 401u || !takes_supplied_credentials) {
            response_started(request);
            return decide_request(decision);
        }
        // NB: The blocking listeners of onAuthRequired answer while the response waits. RequestServer sends the request
        //     once more with the credentials that they supply, as other browsers do, and the process of the page never
        //     sees them, nor the 401.
        requests_awaiting_decision().set(web_request_id, { request.id, false });
        dispatch("onAuthRequired"sv, request, web_request_id, {}, [web_request_id, request, decision = move(decision), decide_request = move(decide_request), response_started](Decision auth_decision) mutable {
            if (!decision.response_body_filter_id.has_value())
                decision.response_body_filter_id = auth_decision.response_body_filter_id;
            auto awaiting = requests_awaiting_decision().take(web_request_id);
            if (awaiting.has_value() && awaiting->has_finished) {
                decision.cancel |= auth_decision.cancel;
                return decide_request(decision);
            }
            if (auth_decision.cancel) {
                did_cancel(request);
                decision.cancel = true;
                return decide_request(decision);
            }
            if (auth_decision.supplied_username.has_value()) {
                decision.supplied_username = move(auth_decision.supplied_username);
                decision.supplied_password = move(auth_decision.supplied_password);
            } else {
                response_started(request);
            }
            decide_request(decision);
        });
    });
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onBeforeRedirect
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onCompleted
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/onErrorOccurred
void request_did_finish(RefPtr<BrowsingSession> const& session, ExtensionWebRequest request, Optional<Requests::NetworkError> network_error, WasStopped was_stopped, DecisionID awaited_web_request_id)
{
    if (auto awaiting = requests_awaiting_decision().get(awaited_web_request_id); awaited_web_request_id.id != 0 && awaiting.has_value()) {
        awaiting->has_finished = true;
        if (request.id == 0)
            request.id = awaiting->id;
    }
    // NB: A request that ends while it is held is told of no more. Extensions never saw it start if it was held for
    //     onBeforeRequest, and as other browsers do, they see no event of a request before that one. Every hop of a
    //     redirect chain has the ID of the request, so the event of the hop that ended is the one its decision names.
    if (awaited_web_request_id.id != 0) {
        if (auto index = held_dispatches().find_first_index_if([&](auto const& held) { return held.web_request_id == awaited_web_request_id; }); index.has_value()) {
            auto held = held_dispatches().take(*index);
            held.on_decided({});
            if (held.event_name == "onBeforeRequest"sv)
                return;
        }
        // NB: An event that a listener holds for as long as it likes waits for nothing once its request ended.
        Vector<u64> tokens;
        for (auto const& [token, pending] : pending_events()) {
            if (pending->web_request_id == awaited_web_request_id)
                tokens.append(token);
        }
        for (auto token : tokens)
            decide(token);
    }
    if (!session || !observed_events(session->is_private()).finished)
        return;
    request.is_private = session->is_private() == IsPrivate::Yes;
    if (request.id == 0)
        request.id = Extension::allocate_event_token();
    // NB: RequestServer reports a redirect that the client stopped as it followed it as one that was not stopped.
    if (was_stopped == WasStopped::Yes) {
        request.error = "net::ERR_ABORTED"sv;
        notify("onErrorOccurred"sv, request);
        return;
    }
    if (network_error.has_value()) {
        request.error = error_name(*network_error);
        notify("onErrorOccurred"sv, request);
        return;
    }
    // NB: The client follows a redirect, of the server or of a listener, as a new request.
    request.redirect_url = redirect_url_of(request);
    notify(request.redirect_url.has_value() ? "onBeforeRedirect"sv : "onCompleted"sv, request);
}

// NB: The listeners of a document that went away are also forgotten as an event finds its recipients, but the events
//     that RequestServer asks about, and the URLs that no memory cache serves, are those of listeners that still exist.
// Waits no longer for the documents that went away, and decides each event that waits for no document any more.
static void stop_awaiting(Function<bool(Web::HTML::CrossProcessId, AwaitedDocument const&)> const& went_away, Extension const* unloaded_extension)
{
    Vector<u64> decided_tokens;
    for (auto& [token, pending] : pending_events()) {
        if (unloaded_extension)
            pending->will_lose_proxy_listeners_of(*unloaded_extension);
        pending->awaited_documents.remove_all_matching([&](auto document_id, auto const& awaited) {
            if (!went_away(document_id, awaited))
                return false;
            retire_deliveries(document_id, awaited);
            if (pending->event_name == proxy_event) {
                pending->has_lost_proxy_listener = true;
                pending->decide_from_answers();
            }
            return true;
        });
        if (unloaded_extension)
            pending->refresh_rule_headers(unloaded_extension);
        if (unloaded_extension && pending->answers.remove_all_matching([&](auto const& answer) { return answer.extension.ptr() == unloaded_extension; }))
            pending->decide_from_answers();
        if (pending->decision.cancel || pending->awaited_documents.is_empty())
            decided_tokens.append(token);
    }
    for (auto token : decided_tokens)
        decide(token);
}

static void background_pages_may_have_gone_away()
{
    // NB: Pages also close once the application is gone, as the browser exits.
    if (!Application::is_initialized() || !Application::has_extension_registry())
        return;
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (auto* background_page = extension->background_page())
            background_page->documents_may_have_gone_away();
    }
}

void documents_may_have_gone_away()
{
    background_pages_may_have_gone_away();
    // NB: A document whose listener got an event may have removed its listeners since, so the event still waits for it.
    if (!s_extensions_keep_state_of_documents && pending_events().is_empty() && response_filter_peers().is_empty() && held_dispatches().is_empty())
        return;
    // NB: A document that is active now may be gone again by the time the events are released.
    for (auto& held : held_dispatches()) {
        if (held.commit == HeldDispatch::Commit::Awaited && state_of_document(*held.request.document_id) == RequestingDocument::IsActive)
            held.commit = HeldDispatch::Commit::Done;
    }
    static bool s_is_scheduled = false;
    if (exchange(s_is_scheduled, true))
        return;
    Core::deferred_invoke([] {
        s_is_scheduled = false;
        background_pages_may_have_gone_away();
        for (auto const& extension : Application::extension_registry().extensions()) {
            Vector<Web::HTML::CrossProcessId> documents;
            // NB: A document adds its listeners as its scripts run, which they may before the Hub commits it.
            WebContentPage::for_each_extension_document(*extension, [&](WebContentPage&, Web::HTML::CrossProcessId document_id) { documents.append(document_id); }, WebContentPage::IncludeDocumentsToCommit::Yes);
            extension->retain_documents(documents);
            drop_response_filters([&](auto const& peer) { return peer.extension.ptr() == extension.ptr() && !documents.contains_slow(peer.document_id); });
            stop_awaiting([&](auto document_id, auto const& awaited) { return awaited.extension.ptr() == extension.ptr() && !documents.contains_slow(document_id); });
        }
        listeners_may_have_changed();
        hold_may_have_ended();
    });
}

void page_did_close(WebContentPage& page)
{
    drop_response_filters([&](auto const& peer) { return peer.page == &page; });
    requester_did_close(page.resource_requester_id());
    documents_may_have_gone_away();
    stop_awaiting([&](auto, auto const& awaited) { return awaited.page == &page; });
}

void extension_did_unload(Extension const& extension)
{
    drop_response_filters([&](auto const& peer) { return peer.extension.ptr() == &extension; });
    stop_awaiting([&](auto, auto const& awaited) { return awaited.extension.ptr() == &extension; }, &extension);

    // NB: A request that is held has no proxy from the extension yet, and fails as one that asked it does.
    auto would_ask_extension = [&](ExtensionWebRequest const& request) {
        return must_wait_for_start_of(extension, proxy_event, request)
            || (extension.may_run_in(request.is_private ? IsPrivate::Yes : IsPrivate::No) && extension.has_web_request_recipients(proxy_event, request));
    };
    Vector<HeldDispatch> lost;
    for (size_t i = 0; i < held_dispatches().size();) {
        auto const& held = held_dispatches()[i];
        if (held.event_name == proxy_event && would_ask_extension(held.request))
            lost.append(held_dispatches().take(i));
        else
            ++i;
    }
    for (auto& held : lost) {
        Decision decision;
        decision.cancel = true;
        held.on_decided(move(decision));
    }
}

void extension_permissions_did_change(Extension const& extension)
{
    Vector<u64> decided_tokens;
    for (auto& [token, pending] : pending_events()) {
        pending->refresh_rule_headers();
        if (extension.web_request_may_block(pending->event_name, pending->url, pending->resource_type, pending->document_url))
            continue;
        pending->will_lose_proxy_listeners_of(extension);
        pending->awaited_documents.remove_all_matching([&](auto document_id, auto const& awaited) {
            if (awaited.extension.ptr() != &extension)
                return false;
            retire_deliveries(document_id, awaited);
            return true;
        });
        if (pending->answers.remove_all_matching([&](auto const& answer) { return answer.extension.ptr() == &extension; }))
            pending->decide_from_answers();
        if (pending->decision.cancel || pending->awaited_documents.is_empty())
            decided_tokens.append(token);
    }
    for (auto token : decided_tokens)
        decide(token);
    // NB: The rest of the body goes on unfiltered.
    drop_response_filters([&](auto const& peer) { return peer.extension.ptr() == &extension && !extension.may_filter_response(peer.url, peer.resource_type, peer.document_url); }, ResponseFilterDrop::PermissionRemoved);
    // NB: A request that the extension held at start, which it may no longer do, goes on.
    hold_may_have_ended();
    listeners_may_have_changed();
}

// The commands of did_control_response_filter() that the Hub handles itself. See response_filters.rs for the others.
static constexpr u8 attach_response_filter_command = 0;

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/webRequest/filterResponseData
// NB: As in other browsers, a filter attaches only while a blocking listener of the extension handles an event of the
//     request before its response body starts, with the permission to block requests and the host permission for its
//     URL. Any other attach fails, with the error that other browsers give.
static void attach_response_filter(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 filter_id, u64 request_id)
{
    auto refuse = [&] {
        page.async_end_extension_response_filter(document_id, filter_id, "Invalid request ID"_string);
    };
    // NB: A document gives each of its filters an ID of its own.
    if (any_of(response_filter_peers(), [&](auto const& entry) { return entry.value.page == &page && entry.value.document_id == document_id && entry.value.filter_id == filter_id; }))
        return;
    PendingEvent* event = nullptr;
    RefPtr<Extension> extension;
    for (auto& [token, pending] : pending_events()) {
        if (pending->request_id != request_id || pending->web_request_id.id == 0 || pending->event_name == proxy_event)
            continue;
        auto awaited = pending->awaited_documents.get(document_id);
        if (!awaited.has_value() || awaited->page != &page || awaited->unanswered_tokens.is_empty())
            continue;
        event = pending.ptr();
        extension = awaited->extension;
        break;
    }
    if (!event || event->resource_type == "websocket"sv || !extension->may_filter_response(event->url, event->resource_type, event->document_url))
        return refuse();
    // NB: The filter of a request whose RequestServer went away would never end.
    auto control_client = request_server_control_clients().get(event->web_request_id.server_id);
    if (!control_client.has_value() || !*control_client)
        return refuse();
    u64 link = 0;
    u64 new_server_filter = 0;
    if (!FFI::web_extensions_response_filters_attach(event->web_request_id.server_id, request_id, bytes_of(extension->id().bytes()), &link, &new_server_filter))
        return refuse();
    if (new_server_filter != 0)
        event->response_body_filter_id = new_server_filter;
    auto watch = ResponsivenessWatch::create(page, [process = NonnullRefPtr { page.client() }] { process_stopped_responding(process); });
    response_filter_peers().set(link, { page, document_id, filter_id, extension.release_nonnull(), event->url, event->resource_type, event->document_url, move(watch) });
}

void did_control_response_filter(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 filter_id, u8 command, u64 argument, ReadonlyBytes data)
{
    if (command == attach_response_filter_command)
        return attach_response_filter(page, document_id, filter_id, argument);
    for (auto const& [link, peer] : response_filter_peers()) {
        if (peer.page == &page && peer.document_id == document_id && peer.filter_id == filter_id)
            return FFI::web_extensions_response_filters_command(link, command, argument, bytes_of(data), &response_filter_sink());
    }
}

void request_server_did_start(u64 server_id, Requests::RequestControlClient& control_client)
{
    request_server_control_clients().set(server_id, control_client);
    control_client.on_response_body_filter_data = [server_id](u64 filter, ByteBuffer data) {
        FFI::web_extensions_response_filters_server_data(server_id, filter, bytes_of(data), false, &response_filter_sink());
    };
    control_client.on_response_body_filter_finished = [server_id](u64 filter) {
        FFI::web_extensions_response_filters_server_data(server_id, filter, {}, true, &response_filter_sink());
    };
    control_client.on_response_body_filter_failed = [server_id](u64 filter, u8 reason) {
        FFI::web_extensions_response_filters_server_failed(server_id, filter, reason, &response_filter_sink());
    };
}

void request_server_went_away(u64 server_id)
{
    request_server_control_clients().remove(server_id);
    FFI::web_extensions_response_filters_server_went_away(server_id, &response_filter_sink());
}

// NB: A document answers each event that it got once, from the page that the event went to.
bool did_reply_to_event(WebContentPage& page, Web::HTML::CrossProcessId document_id, u64 delivery_token, bool has_response, Optional<String> const& response_json)
{
    // NB: The token is copied, as the delivery is forgotten below.
    auto event_token = event_tokens_of_deliveries().get(delivery_token);
    if (!event_token.has_value())
        return false;
    u64 token = *event_token;
    auto it = pending_events().find(token);
    if (it == pending_events().end())
        return false;
    auto& pending = *it->value;
    auto awaited = pending.awaited_documents.find(document_id);
    if (awaited == pending.awaited_documents.end() || awaited->value.page != &page)
        return true;
    auto& unanswered_tokens = awaited->value.unanswered_tokens;
    if (!unanswered_tokens.remove_first_matching([&](auto unanswered_token) { return unanswered_token == delivery_token; }))
        return true;
    event_tokens_of_deliveries().remove(delivery_token);
    auto extension = awaited->value.extension;
    if (unanswered_tokens.is_empty())
        pending.awaited_documents.remove(awaited);

    if (pending.event_name == proxy_event) {
        if (!has_response) {
            pending.has_lost_proxy_listener = true;
            pending.decide_from_answers();
        }
        // INTEROP: As in other browsers, a request uses the proxy configuration if the answer is not valid.
        if (has_response && response_json.has_value()) {
            Function<void(String)> on_error = [&](String error) { fire_proxy_error(*extension, error); };
            Vector<Requests::ProxyChoice> choices;
            if (response_json->bytes().size() > max_blocking_response_length)
                on_error("ProxyInfoData: The answer is too long"_string);
            else
                choices = Extension::parse_proxy_answers(*response_json, move(on_error));
            for (auto& choice : choices) {
                Decision decision;
                decision.proxy_choice = move(choice);
                pending.answers.append({ extension, move(decision) });
            }
            pending.decide_from_answers();
        }
    } else if (has_response && response_json.has_value() && response_json->bytes().size() <= max_blocking_response_length) {
        auto response = extension->parse_blocking_response(*response_json, pending.event_name, pending.url, pending.resource_type, pending.document_url);
        // NB: The document whose listener gave a data: URL that the Hub passes over is told why, and the request goes on.
        for (auto& refusal : response.refused_data_redirects)
            page.async_deliver_extension_event(document_id, {}, 0, "webRequest.dataRedirectRefused"_string, move(refusal));
        pending.answers.append({ extension, Decision { .cancel = response.cancel, .redirect_url = move(response.redirect_url), .response_body = move(response.response_body), .response_content_type = move(response.response_content_type), .headers = move(response.headers), .extension_request_id = 0, .response_body_filter_id = {}, .supplied_username = move(response.username), .supplied_password = move(response.password).value_or({}), .proxy_choice = {} } });
        pending.decide_from_answers();
    }
    if (pending.decision.cancel || pending.awaited_documents.is_empty())
        decide(token);
    return true;
}

}

namespace WebView {

ResourceRequesterID next_resource_requester_id()
{
    static u64 s_last_id = 0;
    return ResourceRequesterID { ++s_last_id };
}

}
