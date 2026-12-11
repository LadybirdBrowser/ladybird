/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

// The renderer's side of the WebExtension APIs.
//
// A process that hosts the pages of an extension gives each document of the extension's origin the extension's API,
// in its main world. Before any script of the document runs, the API surface script (ExtensionAPI.js) builds the
// `browser` and `chrome` objects there. It gets three native functions, which it keeps to itself:
// - send(namespace, function, argumentsJSON): sends a request to the Hub, and returns the ID that its response has.
// - reply(token, hasListeners, hasResponse, responseJSON, error): answers the event with the token, once.
// - setHandler(handler): the function that gets what the Hub sends, as handler("response", requestId, error,
//   resultJSON) and handler("event", token, "namespace.event", argumentsJSON).
// Values cross as JSON, which the surface script makes and reads. The Hub checks every request.
namespace Web::WebExtensions {

// The process hosts the pages of the extension with the UUID. Documents of its origin get its API, built from the
// bootstrap data: the JSON of what the API needs from its start.
WEB_API void set_hosted_extension(String uuid, String bootstrap_json);

// The document has its Window and its ID, and no script of it ran yet.
WEB_API void document_was_created(DOM::Document&);
// The document is being destroyed, and its API stops working.
WEB_API void document_is_going_away(DOM::Document&);

// The Hub's response to a request of the document.
WEB_API void deliver_response(HTML::CrossProcessId document_id, u64 request_id, Optional<String> error, Optional<String> result_json);
// An event of the API for the document, which it answers with the token, unless the token is 0. Returns false if the
// document has no API to give it to, which leaves the answer to the caller.
WEB_API bool deliver_event(HTML::CrossProcessId document_id, u64 token, String event_name, String arguments_json);
// The Hub needs no answer to the event with the token any more, as another document answered it.
WEB_API void retire_event(HTML::CrossProcessId document_id, u64 token);

}
