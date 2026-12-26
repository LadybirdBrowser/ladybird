/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

// The Hub's side of the ports of extensions, which runtime.connect() and tabs.connect() open.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/Port
//
// The Hub owns each port: it gives the port its ID, knows the documents at its ends, and passes on only what one of
// those documents posts on it, to the other end. It tells who opened the port from what it knows, never from what a
// process claims. A port closes once a document at either end goes away, and each end that did not close it learns
// that once.
namespace WebView::ExtensionPorts {

// A document at an end of a port: a page of the extension, or a document whose content scripts of the extension use
// the port.
struct PortEnd {
    RefPtr<WebContentPage> page;
    Web::HTML::CrossProcessId document_id;
    // The UUID of the extension whose content scripts use the port, or none for a page of the extension.
    Optional<String> content_script_extension_uuid;
};

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connect
// Opens a port with the name, as JSON, from the end to the other pages of the extension, and resolves the request
// with the ID of the port.
WEBVIEW_API void connect(Extension&, PortEnd opener, String const& sender_json, ExtensionAPIReply reply, String const& name_json);

// Calls the callback with the ID of each port that waits for the background page of the extension with the UUID to start.
WEBVIEW_API void for_each_port_waiting_for_background_page(String const& extension_uuid, Function<void(u64 port_id)> const&);
void open_waiting_port(Extension const&, u64 port_id);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/tabs/connect
// Opens a port with the name, as JSON, from the end to the documents that ExtensionContentScripts::
// for_each_message_target() finds.
void connect_to_tab(Extension const&, PortEnd opener, String const& sender_json, ExtensionAPIReply const& reply, CanonicalTraversable const&, ExtensionTabsAction const&);

void connect_to_native_application(Extension const&, PortEnd opener, ExtensionAPIReply const& reply, String const& host_json);
void close_native_ports(String const& extension_uuid, StringView error);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/Port#postmessage
void post_message(Extension const&, PortEnd const& from, ExtensionAPIReply const& reply, u64 port_id, String const& message_json);

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/Port#disconnect
void disconnect(Extension const&, PortEnd const& from, ExtensionAPIReply const& reply, u64 port_id);

// A document answers the runtime.onConnect event of a port. Returns whether the token is that of a port.
bool did_reply_to_connect(WebContentPage&, Web::HTML::CrossProcessId, Optional<String> const& content_script_extension_uuid, u64 token, bool has_listeners);

// The document is no longer the active document of its navigable, or its navigable is gone.
WEBVIEW_API void document_did_go_away(WebContentPage const&, Web::HTML::CrossProcessId);
void page_did_close(WebContentPage&);

// The extension with the UUID unloaded, so its ports close, and the documents at their ends that stay learn that.
void extension_did_unload(String const& extension_uuid);
WEBVIEW_API void user_scripts_revoked(String const& context_id);

}
