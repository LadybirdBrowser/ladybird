/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibGC/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

// The renderer's side of the WebExtension APIs.
//
// A process that hosts the pages of an extension gives each document of the extension's origin the extension's API,
// in its main world. Before any script of the document runs, the API surface script (ExtensionAPI.js) builds the
// `browser` and `chrome` objects there. It keeps the native functions that it gets to itself, among them:
// - send(namespace, function, argumentsJSON): sends a request to the Hub, and returns the ID that its response has.
// - reply(token, hasListeners, hasResponse, responseJSON, error): answers the event with the token, once.
// - setHandler(handler): the function that gets what the Hub sends, as handler("response", requestId, error,
//   resultJSON) and handler("event", token, "namespace.event", argumentsJSON).
// Values cross as JSON, which the surface script makes and reads. The Hub checks every request.
//
// The content scripts of an extension get the API of content scripts, a few of the functions of the API, which the
// surface script builds in the realm of the extension's wrapper world, so that the scripts of the page see none of it.
namespace Web::WebExtensions {

// The process hosts the pages of the extension with the UUID. Documents of its origin get its API, built from the
// bootstrap data: the JSON of what the API needs from its start.
WEB_API void set_hosted_extension(String uuid, String bootstrap_json);
// The extension that the process hosts the pages of was unloaded, and its documents that remain, such as its frames in
// pages of other origins, get nothing more of its permissions.
WEB_API void hosted_extension_did_unload();
WEB_API void revoke_content_script_page_access(u64 extension_load_serial);

// Whether the process hosts the pages of an extension.
WEB_API bool process_hosts_extension_pages();

// The document has its Window and its ID, and no script of it ran yet.
WEB_API void document_was_created(DOM::Document&);
// The document is being destroyed, and its API stops working.
WEB_API void document_is_going_away(DOM::Document&);

// Scripts or injections of the load of the extension with the UUID reached the document. The API of the content scripts
// of an earlier load of the extension in the document stops working, and the requests that they wait for fail.
void load_reached_document(DOM::Document&, String const& extension_uuid, u64 extension_load_serial);

// The load of the extension with the UUID reached the document, as load_reached_document() says. Returns whether it is
// the latest load of the extension that did, so that its content scripts run there.
bool content_script_load_is_current(DOM::Document&, String const& extension_uuid, u64 extension_load_serial);

// Gives the content scripts of the load of the extension with the UUID in the document the API of content scripts, in
// the realm that the document's Window has in the wrapper world of that load, built from the extension's bootstrap
// data. The API of an earlier load of the extension in the document stops working. Returns false for a load that was
// replaced in the document, whose scripts get no API.
WEB_API bool create_content_script_context(DOM::Document&, String const& extension_uuid, u64 extension_load_serial, String const& bootstrap_json, GC::Cell& world_realm);

// Whether the API script of the user scripts of the extension with the UUID is still to run in the document, in the
// API of its content scripts there, which it then counts as run.
bool take_user_script_api_script_turn(DOM::Document&, String const& extension_uuid);
bool user_script_api_script_ran(DOM::Document&, String const& extension_uuid);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/userScripts_legacy/onBeforeScript
// A user script with the metadata, as JSON, is about to run in the realm of its own wrapper world, and the API of the
// content scripts of the extension with the UUID in the document fires userScripts.onBeforeScript, if it has the API.
void fire_before_user_script(DOM::Document&, String const& extension_uuid, GC::Cell& user_script_realm, String const& metadata_json);

// The Hub's response to a request of the document, or of the content scripts of the extension with the UUID in it.
WEB_API void deliver_response(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 request_id, Optional<String> error, Optional<String> result_json);
// An event of the API for the document, or for the content scripts of the extension with the UUID in it, which it
// answers with the token, unless the token is 0. Returns false if there is no API to give it to, which leaves the
// answer to the caller.
// The Hub tells whether a webRequest event is for a request that this process made, which a page cannot set.
enum class RequestOfThisProcess : u8 {
    No,
    Yes,
};
WEB_API bool deliver_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token, String event_name, String arguments_json, RequestOfThisProcess = RequestOfThisProcess::No);
// The Hub needs no answer to the event with the token any more, as another document answered it.
WEB_API void retire_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token);
// More of the input of the filter of webRequest.filterResponseData() of the document, with the ID that the document
// gave it, or its end, with an error if it failed.
WEB_API void deliver_response_filter_data(HTML::CrossProcessId document_id, u64 filter_id, ReadonlyBytes data);
WEB_API void end_response_filter(HTML::CrossProcessId document_id, u64 filter_id, Optional<String> const& error);

}
