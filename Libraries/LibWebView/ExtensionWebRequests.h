/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashFunctions.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Traits.h>
#include <LibRequests/NetworkError.h>
#include <LibRequests/RequestControlClient.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Forward.h>
#include <LibWebView/HelperProcess.h>

// The Hub's side of the webRequest API of extensions.
//
// RequestServer asks the Hub about each request that extensions may see before it starts the request, and waits for
// the answer. The Hub sends the event to the documents of the extensions whose listeners the request matches, and
// decides from what the blocking listeners answer: to cancel the request, to redirect it, or to let it go on. It waits
// for them until they answer or cannot: their document went away, their extension unloaded, or their process stopped
// responding.
namespace WebView::ExtensionWebRequests {

// The ID of a decision that a RequestServer awaits. Each RequestServer counts its own, so an ID names a decision only
// together with its server. An ID of 0 names none.
struct DecisionID {
    u64 server_id { 0 };
    u64 id { 0 };

    bool operator==(DecisionID const&) const = default;
};

struct ObservedEvents {
    bool before_request { false };
    bool before_send_headers { false };
    bool headers_received { false };
    bool finished { false };
    // The match patterns of the URLs of the requests whose body an onBeforeRequest listener reads, or of more URLs.
    Vector<String> request_body_url_patterns;
    Vector<String> observed_url_patterns;
    // The match patterns of the URLs whose proxies a proxy.onRequest listener chooses, or of more URLs.
    Vector<String> proxy_url_patterns;

    bool operator==(ObservedEvents const&) const = default;
};
WEBVIEW_API ObservedEvents observed_events(IsPrivate);
WEBVIEW_API ReadonlySpan<String> urls_that_extensions_observe(IsPrivate);
// A page of an extension may have added or removed a webRequest listener, or registered or unregistered content scripts
// with contentScripts, or gone away.
void listeners_may_have_changed();
// While one exists, RequestServer keeps asking for the listeners it knows of, so that no request goes out directly between
// the unload of an extension that chooses proxies and its next load.
class KeepListenedEvents {
    AK_MAKE_NONCOPYABLE(KeepListenedEvents);
    AK_MAKE_NONMOVABLE(KeepListenedEvents);

public:
    KeepListenedEvents();
    ~KeepListenedEvents();
};
// An extension may have stopped holding requests for the blocking listeners of its last session, or unloaded, or a
// document that events wait for may have become active, or been abandoned, so the events that waited go on.
void hold_may_have_ended();
// Whether an event of a request is held until the background page of the extension has started.
WEBVIEW_API bool is_holding_request_for(Extension const&);
// Calls the callback once an event of a request is held for that, at once if one is.
void when_request_held_for_testing(Function<void()>);
void when_no_event_waits_for_testing(URL::URL, Function<void()>);
// A document may have become active, or gone away. Once the current task ends, the events that waited for it go on, and
// the webRequest listeners of a document of an extension that is gone are forgotten, as are the content scripts that it
// registered with contentScripts.register().
void documents_may_have_gone_away();

// The URL of the document that a request of the RequestServer client is for, as far as the Hub knows it.
Optional<URL::URL> document_url_of_request(int client_id, Optional<u64> page_id, Optional<u64> document_namespace_id, Optional<u64> document_local_id, Optional<URL::URL> document_url);

// The frame of the tab that a request of the RequestServer client is for: that of the navigation that the Hub fetches
// for its navigable, or of the document that the process of the client hosts or that its dedicated worker belongs to.
// NB: The Hub takes none of them from the process that makes the request, but from where it placed the navigation or the
//     document.
struct RequestFrame {
    u64 frame_id { 0 };
    i64 parent_frame_id { -1 };
    Optional<URL::Origin> document_origin {};
    Optional<URL::URL> parent_document_url {};
    Optional<Web::HTML::CrossProcessId> document_id {};
};
RequestFrame frame_of_request(int client_id, Optional<u64> page_id, Optional<u64> document_namespace_id, Optional<u64> document_local_id);

// The frame of the tab that the document of the page is in.
RequestFrame frame_of_document(WebContentPage const&, Web::HTML::CrossProcessId document_id);

// The UUID of the extension whose background page has the document that the RequestServer client made the request for.
Optional<String> extension_uuid_of_background_page_request(int client_id, Optional<u64> page_id);
Optional<u64> child_id_of_client(int client_id);
// The extension whose pages or workers the process of the RequestServer client runs, if any.
WEBVIEW_API RefPtr<Extension> extension_of_client(int client_id);

// Connects the process of an extension to the RequestServer of the URL's site, if the extension has a host permission for
// the URL.
WEBVIEW_API Optional<RequestServerClientConnection> connect_for_host_permission(RequestServerSiteBindings&, URL::URL const&);

// A process of a session that is not private asks for the file of an extension that the request is for, which the
// extension's own blocking listeners may cancel first. The requester is the page, worker or navigation that asks.
WEBVIEW_API void will_load_extension_resource(ExtensionWebRequest, ResourceRequesterID, Function<void(bool may_load)>);

// The request of a RequestServer client of the session is about to start, and waits for the decision.
void will_start_request(RefPtr<BrowsingSession> const&, int client_id, DecisionID, u64 web_request_chain_id, ExtensionWebRequest, Requests::RequestControlClient::DecideWebRequest);

// The request, with the ID that the Hub gave it if it saw it before, is about to go out with its headers, and waits for
// the decision.
void will_send_headers(RefPtr<BrowsingSession> const&, DecisionID, ExtensionWebRequest, Requests::RequestControlClient::DecideWebRequest);

// The request, with the ID that the Hub gave it if it saw it before, is about to connect, and waits for the proxies that
// the proxy.onRequest listeners choose.
void choose_proxy(RefPtr<BrowsingSession> const&, int client_id, DecisionID, u64 web_request_chain_id, ExtensionWebRequest, Requests::RequestControlClient::DecideWebRequest);

// The headers of the response to the request, with the ID that the Hub gave it if it saw it before, arrived, and the
// response waits for the decision. takes_supplied_credentials: whether RequestServer sends the request again with
// credentials that listeners of onAuthRequired supply, which it decides by the rules of Fetch.
void headers_received(RefPtr<BrowsingSession> const&, DecisionID, ExtensionWebRequest, bool takes_supplied_credentials, Requests::RequestControlClient::DecideWebRequest);

// The request, with the ID that the Hub gave it if it saw it before, finished, failed with the error, or was stopped by
// its client, while RequestServer waited for the decision with the ID, if any.
enum class WasStopped : u8 {
    No,
    Yes,
};
void request_did_finish(RefPtr<BrowsingSession> const&, ExtensionWebRequest, Optional<Requests::NetworkError>, WasStopped, DecisionID awaited);

// The documents of the page answer none of the events they got, and the page waits for no resource load.
void page_did_close(WebContentPage&);

// The page, worker or navigation waits for no resource load any more.
void requester_did_close(ResourceRequesterID);

// The extension unloads, so the requests that wait for its blocking listeners go on as if it had none, and what it
// answered no longer counts. listeners_may_have_changed() is for once it is gone.
void extension_did_unload(Extension const&);
// Waits no longer for the answers that the extension may no longer give, as its permissions changed, and the requests
// that wait for none any more go on. An answer that comes later is ignored.
void extension_permissions_did_change(Extension const&);

// A command of a filter of webRequest.filterResponseData() of the document of the page, with the ID that the document
// gave it, see web_extensions/response_filters.rs: 0 attaches it to the request with the ID that the argument is, for
// which the document has a blocking delivery that it did not answer yet.
void did_control_response_filter(WebContentPage&, Web::HTML::CrossProcessId document_id, u64 filter_id, u8 command, u64 argument, ReadonlyBytes data);

// The RequestServer with the ID started, whose response body filters the Hub reaches through its control client, or
// went away.
void request_server_did_start(u64 server_id, Requests::RequestControlClient&);
void request_server_went_away(u64 server_id);

// The document of the page answered an event with the token. Returns false if the token is not that of a webRequest
// event.

bool did_reply_to_event(WebContentPage&, Web::HTML::CrossProcessId document_id, u64 token, bool has_response, Optional<String> const& response_json);

}

template<>
struct AK::Traits<WebView::ExtensionWebRequests::DecisionID> : public AK::DefaultTraits<WebView::ExtensionWebRequests::DecisionID> {
    static unsigned hash(WebView::ExtensionWebRequests::DecisionID const& id) { return pair_int_hash(u64_hash(id.server_id), u64_hash(id.id)); }
};
