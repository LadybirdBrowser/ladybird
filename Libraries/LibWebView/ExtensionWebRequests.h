/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibRequests/RequestControlClient.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Extension.h>
#include <LibWebView/Forward.h>

// The Hub's side of the webRequest API of extensions.
//
// RequestServer asks the Hub about each request that extensions may see before it starts the request, and waits for
// the answer. The Hub sends the event to the documents of the extensions whose listeners the request matches, and
// decides from what the blocking listeners answer: to cancel the request, to redirect it, or to let it go on. It waits
// for them only so long, so that an extension that hangs cannot stall the browser's requests.
namespace WebView::ExtensionWebRequests {

// Whether the RequestServers of a session ask the Hub about requests: if a page of an extension has a webRequest
// listener, and never in a private session.
WEBVIEW_API bool are_observed(IsPrivate);
// A page of an extension may have added or removed a webRequest listener, or gone away.
void listeners_may_have_changed();

// The URL of the document that a request of the RequestServer client is for, as the client's process names it, if the
// Hub takes it.
Optional<URL::URL> document_url_of_request(int client_id, Optional<URL::URL> document_url);

// The request of a RequestServer client of the session is about to start, and waits for the decision.
void will_start_request(RefPtr<BrowsingSession> const&, ExtensionWebRequest, Requests::RequestControlClient::DecideWebRequest);

// The documents of the page answer none of the events they got.
void page_did_close(WebContentPage&);

// The document of the page answered an event with the token. Returns false if the token is not that of a webRequest
// event.

bool did_reply_to_event(WebContentPage&, Web::HTML::CrossProcessId document_id, u64 token, bool has_response, Optional<String> const& response_json);

}
