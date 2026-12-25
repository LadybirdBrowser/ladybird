/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/HTML/WorkerScriptRequests.h>

namespace Web::HTML {

using Request = Fetch::Infrastructure::Request;

// "Create a classic worker script request" of https://github.com/whatwg/html/pull/12837
NonnullRefPtr<Request> create_a_classic_worker_script_request(URL::URL url, NonnullRefPtr<RemoteEnvironmentSettings const> fetch_client, Request::Destination destination)
{
    // return a new request whose URL is url, client is fetchClient, destination is destination, initiator type is
    // "other", mode is "same-origin", credentials mode is "same-origin", parser metadata is "not-parser-inserted", and
    // whose use-URL-credentials flag is set.
    auto request = Request::create();
    request->set_url(move(url));
    request->set_client(move(fetch_client));
    request->set_destination(destination);
    request->set_initiator_type(Request::InitiatorType::Other);
    request->set_mode(Request::Mode::SameOrigin);
    request->set_credentials_mode(Request::CredentialsMode::SameOrigin);
    request->set_parser_metadata(Request::ParserMetadata::NotParserInserted);
    request->set_use_url_credentials(true);
    return request;
}

// "Create a module script request" of https://github.com/whatwg/html/pull/12837
NonnullRefPtr<Request> create_a_module_worker_script_request(URL::URL url, NonnullRefPtr<RemoteEnvironmentSettings const> fetch_client, Request::Destination destination, Request::CredentialsMode credentials_mode)
{
    // 1. Let request be a new request whose URL is url, mode is "cors", referrer is referrer, and client is fetchClient.
    auto request = Request::create();
    request->set_url(move(url));
    request->set_mode(Request::Mode::CORS);
    request->set_referrer(Request::Referrer::Client);
    request->set_client(move(fetch_client));

    // 2. Set request's destination to the result of running the fetch destination from module type steps given
    //    destination and moduleType.
    request->set_destination(destination);

    // 3. If destination is "worker", "sharedworker", or "serviceworker", and isTopLevel is true, then set request's
    //    mode to "same-origin".
    request->set_mode(Request::Mode::SameOrigin);

    // 4. Set request's initiator type to "script".
    request->set_initiator_type(Request::InitiatorType::Script);

    // 5. Set up the module script request given request and options.
    request->set_parser_metadata(Request::ParserMetadata::NotParserInserted);
    request->set_credentials_mode(credentials_mode);

    // 6. Return request.
    return request;
}

}
