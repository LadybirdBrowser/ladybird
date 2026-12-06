/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/CustomEvent.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Internals/WebUI.h>
#include <LibWeb/WebDriver/JSON.h>
#include <WebContent/WebUIConnection.h>

namespace WebContent {

static JS::PropertyKey const& ladybird_property()
{
    static NeverDestroyed<JS::PropertyKey> property { "ladybird"_utf16_fly_string };
    return *property;
}

static Utf16FlyString const& web_ui_loaded_event()
{
    static NeverDestroyed<Utf16FlyString> event { "WebUILoaded"_utf16_fly_string };
    return *event;
}

static Utf16FlyString const& web_ui_message_event()
{
    static NeverDestroyed<Utf16FlyString> event { "WebUIMessage"_utf16_fly_string };
    return *event;
}

ErrorOr<NonnullRefPtr<WebUIConnection>> WebUIConnection::connect(IPC::TransportHandle handle, Web::DOM::Document& document)
{
    auto transport = TRY(handle.create_transport());
    return adopt_ref(*new WebUIConnection(move(transport), document));
}

WebUIConnection::WebUIConnection(NonnullOwnPtr<IPC::Transport> transport, Web::DOM::Document& document)
    : IPC::ConnectionFromClient<WebUIClientEndpoint, WebUIServerEndpoint>(*this, move(transport), 1)
    , m_document(document)
{
    auto& realm = m_document->relevant_settings_object().realm();
    auto& window = Web::HTML::relevant_window(realm.global_object());
    realm.global_object().define_direct_property(ladybird_property(), Web::Bindings::wrap(Web::Bindings::host_defined_wrapper_world(realm), realm, Web::Internals::WebUI::create(window)), JS::default_attributes);

    Web::HTML::queue_a_task(Web::HTML::Task::Source::Unspecified, nullptr, m_document, GC::create_function(GC::Heap::the(), GC::captures(*m_document), [](auto& document) {
        document.dispatch_event(Web::DOM::Event::create(Web::HTML::relevant_global_object(document), web_ui_loaded_event()));
    }));
}

WebUIConnection::~WebUIConnection()
{
    if (!m_document->window())
        return;

    (void)m_document->relevant_settings_object().realm().global_object().internal_delete(ladybird_property());
}

void WebUIConnection::visit_edges(JS::Cell::Visitor& visitor)
{
    visitor.visit(m_document);
}

void WebUIConnection::send_message(String name, JsonValue data)
{
    if (!m_document->browsing_context())
        return;

    JsonObject detail;
    detail.set("name"sv, move(name));
    detail.set("data"sv, move(data));

    Web::HTML::TemporaryExecutionContext context { m_document->relevant_settings_object() };

    auto event = Web::WebDriver::json_deserialize_into_custom_event(*m_document->browsing_context(), web_ui_message_event(), detail);
    if (event.is_error()) {
        warnln("Unable to serialize JSON data from browser: {}", event.error());
        return;
    }

    m_document->dispatch_event(event.release_value());
}

void WebUIConnection::received_message_from_web_ui(Utf16String const& name, JsonValue data)
{
    if (!m_document->browsing_context())
        return;

    async_received_message(name.to_utf8(), move(data));
}

}
