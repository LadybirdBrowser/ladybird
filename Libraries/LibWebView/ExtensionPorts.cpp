/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/OwnPtr.h>
#include <AK/Vector.h>
#include <LibURL/URL.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionNativeApplication.h>
#include <LibWebView/ExtensionPorts.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionPorts {

// NB: A port stays open for as long as the documents at its ends do, so a page opens only so many, and an extension
//     has only so many open in all.
static constexpr size_t max_ports_per_page = 1024;
static constexpr size_t max_ports_per_extension = 4096;
static constexpr size_t max_native_applications_per_extension = 64;

struct Receiver {
    PortEnd end;
    // Whether the document did not tell yet whether it has runtime.onConnect listeners.
    bool is_awaited { true };
};

struct Port {
    String extension_uuid;
    PortEnd opener;
    Vector<Receiver> receivers;
    // Whether a receiver had runtime.onConnect listeners.
    bool has_receiver { false };
    // The application at the other end of a port that runtime.connectNative() opened, which has no receivers.
    OwnPtr<ExtensionNativeApplication> native_application;
};

static HashMap<u64, Port>& ports()
{
    static NeverDestroyed<HashMap<u64, Port>> ports;
    return *ports;
}

static bool is_same_end(PortEnd const& a, PortEnd const& b)
{
    return a.page == b.page && a.document_id == b.document_id && a.content_script_extension_uuid == b.content_script_extension_uuid;
}

static void deliver(PortEnd const& end, StringView event_name, String const& arguments_json, u64 token = 0)
{
    if (end.page->is_open())
        end.page->async_deliver_extension_event(end.document_id, end.content_script_extension_uuid, token, MUST(String::from_utf8(event_name)), arguments_json);
}

static void respond(PortEnd const& end, u64 request_id, Optional<String> error, Optional<String> result_json)
{
    if (end.page->is_open())
        end.page->async_deliver_extension_api_response(end.document_id, end.content_script_extension_uuid, request_id, move(error), move(result_json));
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/Port#ondisconnect
static void tell_of_disconnect(PortEnd const& end, u64 port_id, Optional<StringView> error = {})
{
    auto error_json = error.has_value() ? MUST(String::formatted("\"{}\"", *error)) : "null"_string;
    deliver(end, "runtime.onPortDisconnect"sv, MUST(String::formatted("[{},{}]", port_id, error_json)));
}

// NB: The opener learns that the port closed once it has no receivers, with an error if none ever listened.
static void close_if_without_receivers(u64 port_id)
{
    auto it = ports().find(port_id);
    if (it == ports().end() || !it->value.receivers.is_empty())
        return;
    tell_of_disconnect(it->value.opener, port_id, it->value.has_receiver ? Optional<StringView> {} : Extension::no_message_receiver_error);
    ports().remove(it);
}

static ErrorOr<void, String> check_port_limits(Extension const& extension, PortEnd const& opener)
{
    size_t ports_of_page = 0;
    size_t ports_of_extension = 0;
    for (auto const& [id, port] : ports()) {
        if (port.extension_uuid != extension.uuid())
            continue;
        ++ports_of_extension;
        if (port.opener.page == opener.page)
            ++ports_of_page;
    }
    if (ports_of_page >= max_ports_per_page || ports_of_extension >= max_ports_per_extension)
        return "Too many ports are open"_string;
    return {};
}

// Gives the port its ID, which the opener learns first, and tells the receivers of it.
static void open(Extension const& extension, PortEnd opener, u64 request_id, Vector<PortEnd> receivers, StringView event_arguments_tail)
{
    auto port_id = Extension::allocate_event_token();
    respond(opener, request_id, {}, String::number(port_id));
    if (receivers.is_empty()) {
        tell_of_disconnect(opener, port_id, Extension::no_message_receiver_error);
        return;
    }
    auto arguments_json = MUST(String::formatted("[{},{}]", port_id, event_arguments_tail));
    Port port { extension.uuid(), move(opener), {}, false, {} };
    for (auto& receiver : receivers) {
        // NB: The token of the event is the ID of the port, which the document answers with whether it listens.
        deliver(receiver, "runtime.onConnect"sv, arguments_json, port_id);
        port.receivers.append({ move(receiver), true });
    }
    ports().set(port_id, move(port));
}

void connect(Extension const& extension, PortEnd opener, String const& sender_json, u64 request_id, String const& name_json)
{
    if (auto result = check_port_limits(extension, opener); result.is_error()) {
        respond(opener, request_id, result.release_error(), {});
        return;
    }
    Vector<PortEnd> receivers;
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) {
        if (document_id == opener.document_id && !opener.content_script_extension_uuid.has_value())
            return;
        receivers.append({ page, document_id, {} });
    });
    open(extension, move(opener), request_id, move(receivers), MUST(String::formatted("{},{}", name_json, sender_json)));
}

void connect_to_tab(Extension const& extension, PortEnd opener, URL::URL const& sender_url, u64 request_id, CanonicalTraversable const& traversable, Optional<u64> frame_id, String const& name_json)
{
    if (auto result = check_port_limits(extension, opener); result.is_error()) {
        respond(opener, request_id, result.release_error(), {});
        return;
    }
    JsonObject sender;
    sender.set("id"sv, extension.id());
    sender.set("url"sv, sender_url.serialize());
    Vector<PortEnd> receivers;
    ExtensionContentScripts::for_each_document(extension, [&](WebContentPage& page, CanonicalNavigable const& navigable) {
        if (&page.traversable() != &traversable || (frame_id.has_value() && navigable.extension_frame_id() != *frame_id))
            return;
        receivers.append({ page, navigable.active_document().id(), extension.uuid() });
    });
    open(extension, move(opener), request_id, move(receivers), MUST(String::formatted("{},{}", name_json, sender.serialized())));
}

static void close_native_port(u64 port_id, Optional<StringView> error)
{
    auto it = ports().find(port_id);
    if (it == ports().end())
        return;
    tell_of_disconnect(it->value.opener, port_id, error);
    ports().remove(it);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/connectNative
void connect_to_native_application(Extension const& extension, PortEnd opener, u64 request_id, String const& host_json)
{
    if (auto result = check_port_limits(extension, opener); result.is_error()) {
        respond(opener, request_id, result.release_error(), {});
        return;
    }
    // An application runs for a while after its port closes, and counts until it has exited.
    if (ExtensionNativeApplication::running_count(extension.id()) >= max_native_applications_per_extension) {
        respond(opener, request_id, "Too many native applications are running"_string, {});
        return;
    }

    auto host = MUST(JsonValue::from_string(host_json)).as_object();
    auto path = host.get_string("path"sv)->to_byte_string();
    auto application = ExtensionNativeApplication::launch(path, host.get_string("manifestPath"sv)->to_byte_string(), extension.id());
    if (application.is_error()) {
        warnln("Unable to start the native messaging host {}: {}", path, application.error());
        respond(opener, request_id, MUST(String::from_utf8(ExtensionNativeApplication::start_error)), {});
        return;
    }

    auto port_id = Extension::allocate_event_token();
    application.value()->on_message = [port_id](String message_json) {
        if (auto port = ports().get(port_id); port.has_value())
            deliver(port->opener, "runtime.onPortMessage"sv, MUST(String::formatted("[{},{}]", port_id, message_json)));
    };
    application.value()->on_close = [port_id](Optional<StringView> error) {
        close_native_port(port_id, error);
    };
    respond(opener, request_id, {}, String::number(port_id));
    ports().set(port_id, Port { extension.uuid(), move(opener), {}, false, application.release_value() });
}

void post_message(Extension const& extension, PortEnd const& from, u64 request_id, u64 port_id, String const& message_json)
{
    auto port = ports().get(port_id);
    if (!port.has_value() || port->extension_uuid != extension.uuid()) {
        respond(from, request_id, "The port is closed"_string, {});
        return;
    }
    if (port->native_application && is_same_end(port->opener, from)) {
        if (port->native_application->post_message(message_json)) {
            respond(from, request_id, {}, {});
            return;
        }
        respond(from, request_id, MUST(String::from_utf8(ExtensionNativeApplication::communication_error)), {});
        close_native_port(port_id, ExtensionNativeApplication::communication_error);
        return;
    }
    auto arguments_json = MUST(String::formatted("[{},{}]", port_id, message_json));
    if (is_same_end(port->opener, from)) {
        for (auto const& receiver : port->receivers)
            deliver(receiver.end, "runtime.onPortMessage"sv, arguments_json);
    } else if (port->receivers.find_first_index_if([&](auto const& receiver) { return is_same_end(receiver.end, from); }).has_value()) {
        deliver(port->opener, "runtime.onPortMessage"sv, arguments_json);
    } else {
        respond(from, request_id, "The port is closed"_string, {});
        return;
    }
    respond(from, request_id, {}, {});
}

void disconnect(Extension const& extension, PortEnd const& from, u64 request_id, u64 port_id)
{
    // NB: A port that is closed already, or that is not the extension's, has nothing to close.
    respond(from, request_id, {}, {});
    auto it = ports().find(port_id);
    if (it == ports().end() || it->value.extension_uuid != extension.uuid())
        return;
    auto& port = it->value;
    if (is_same_end(port.opener, from)) {
        for (auto const& receiver : port.receivers)
            tell_of_disconnect(receiver.end, port_id);
        ports().remove(it);
        return;
    }
    auto removed = port.receivers.remove_all_matching([&](auto const& receiver) { return is_same_end(receiver.end, from); });
    if (removed)
        close_if_without_receivers(port_id);
}

bool did_reply_to_connect(WebContentPage& page, Web::HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token, bool has_listeners)
{
    auto it = ports().find(token);
    if (it == ports().end())
        return false;
    auto& port = it->value;
    PortEnd end { page, document_id, content_script_extension_uuid };
    auto index = port.receivers.find_first_index_if([&](auto const& receiver) { return receiver.is_awaited && is_same_end(receiver.end, end); });
    if (!index.has_value())
        return true;
    if (has_listeners) {
        port.receivers[*index].is_awaited = false;
        port.has_receiver = true;
        return true;
    }
    port.receivers.remove(*index);
    close_if_without_receivers(token);
    return true;
}

// Closes the ports with an end that the predicate picks, and tells the documents at their other ends.
static void close_ends(Function<bool(PortEnd const&)> const& is_gone)
{
    Vector<u64> port_ids;
    for (auto const& [id, port] : ports())
        port_ids.append(id);
    for (auto port_id : port_ids) {
        auto it = ports().find(port_id);
        if (it == ports().end())
            continue;
        auto& port = it->value;
        if (is_gone(port.opener)) {
            for (auto const& receiver : port.receivers) {
                if (!is_gone(receiver.end))
                    tell_of_disconnect(receiver.end, port_id);
            }
            ports().remove(it);
            continue;
        }
        if (port.receivers.remove_all_matching([&](auto const& receiver) { return is_gone(receiver.end); }))
            close_if_without_receivers(port_id);
    }
}

void document_did_go_away(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    if (ports().is_empty())
        return;
    close_ends([&](PortEnd const& end) { return end.page == &page && end.document_id == document_id; });
}

void page_did_close(WebContentPage& page)
{
    if (ports().is_empty())
        return;
    close_ends([&](PortEnd const& end) { return end.page == &page; });
}

void close_native_ports(String const& extension_uuid, StringView error)
{
    Vector<u64> port_ids;
    for (auto const& [port_id, port] : ports()) {
        if (port.native_application && port.extension_uuid == extension_uuid)
            port_ids.append(port_id);
    }
    for (auto port_id : port_ids)
        close_native_port(port_id, error);
}

void extension_did_unload(String const& extension_uuid)
{
    ports().remove_all_matching([&](u64 port_id, Port const& port) {
        if (port.extension_uuid != extension_uuid)
            return false;
        tell_of_disconnect(port.opener, port_id);
        for (auto const& receiver : port.receivers)
            tell_of_disconnect(receiver.end, port_id);
        return true;
    });
}

}
