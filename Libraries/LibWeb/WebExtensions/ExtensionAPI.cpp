/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::WebExtensions {

extern String const& extension_api_surface_script_source;

// The API of one document, or of the content scripts of one extension in a document: the handler that the surface
// script gave, the IDs of the requests that it sent, and the tokens of the events that it did not answer yet.
class ExtensionContext final : public GC::Cell {
    GC_CELL(ExtensionContext, GC::Cell);
    GC_DECLARE_ALLOCATOR(ExtensionContext);

public:
    ExtensionContext(DOM::Document& document, Optional<String> content_script_extension_uuid, u64 extension_load_serial = 0)
        : m_document(document)
        , m_content_script_extension_uuid(move(content_script_extension_uuid))
        , m_extension_load_serial(extension_load_serial)
    {
    }

    DOM::Document& document() const { return m_document; }
    // The UUID of the extension whose content scripts the context is for, or none for an extension page.
    Optional<String> const& content_script_extension_uuid() const { return m_content_script_extension_uuid; }
    // The load of the extension that the content scripts are of.
    u64 extension_load_serial() const { return m_extension_load_serial; }
    GC::Ptr<WebIDL::CallbackType> handler() const { return m_handler; }
    void set_handler(GC::Ref<WebIDL::CallbackType> handler) { m_handler = handler; }

    // Returns the ID of the request, or 0 if the context was torn down, as its scripts keep the API, which sends nothing
    // any more.
    u64 send_request(String namespace_name, String function_name, String arguments_json)
    {
        if (m_is_torn_down)
            return 0;
        auto request_id = m_next_request_id++;
        m_document->page().client().page_did_send_extension_api_request(m_document->id(), m_content_script_extension_uuid, request_id, move(namespace_name), move(function_name), move(arguments_json));
        return request_id;
    }

    void did_receive_event(u64 token) { m_unanswered_events.set(token); }
    void did_retire_event(u64 token) { m_unanswered_events.remove(token); }

    void reply(u64 token, bool has_listeners, bool has_response, Optional<String> response_json, Optional<String> error)
    {
        if (!m_unanswered_events.remove(token))
            return;
        m_document->page().client().page_did_reply_to_extension_event(m_document->id(), m_content_script_extension_uuid, token, has_listeners, has_response, move(response_json), move(error));
    }

    // NB: The Hub waits for an answer to each event, which a context that goes away can no longer give.
    void tear_down()
    {
        for (auto token : m_unanswered_events)
            m_document->page().client().page_did_reply_to_extension_event(m_document->id(), m_content_script_extension_uuid, token, false, false, {}, {});
        m_unanswered_events.clear();
        m_handler = nullptr;
        m_is_torn_down = true;
    }

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_document);
        visitor.visit(m_handler);
    }

    GC::Ref<DOM::Document> m_document;
    Optional<String> m_content_script_extension_uuid;
    u64 m_extension_load_serial { 0 };
    GC::Ptr<WebIDL::CallbackType> m_handler;
    bool m_is_torn_down { false };
    u64 m_next_request_id { 1 };
    HashTable<u64> m_unanswered_events;
};

GC_DEFINE_ALLOCATOR(ExtensionContext);

struct HostedExtension {
    String uuid;
    String bootstrap_json;
};

static Optional<HostedExtension>& hosted_extension()
{
    static NeverDestroyed<Optional<HostedExtension>> extension;
    return *extension;
}

// The contexts of each document: that of the document, if it is a page of the hosted extension, and those of the
// content scripts in it, until the document goes away, or until a document that takes over its Window replaces them.
// NB: The document keeps its contexts alive, so that a document that never becomes active or never goes away leaks
//     nothing here.
static HashMap<HTML::CrossProcessId, Vector<GC::Weak<ExtensionContext>>>& contexts()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, Vector<GC::Weak<ExtensionContext>>>> contexts;
    return *contexts;
}

static GC::Ptr<ExtensionContext> find_context(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid)
{
    auto document_contexts = contexts().get(document_id);
    if (!document_contexts.has_value())
        return nullptr;
    for (auto const& context : *document_contexts) {
        if (context && context->content_script_extension_uuid() == content_script_extension_uuid)
            return context.ptr();
    }
    return nullptr;
}

extern "C" {
// Defined in Bindings/Rust/src/web_extensions/extension_api.rs.
void web_extensions_run_surface_script(HTML::ClassicScript&, ExtensionContext&, FlatPtr bootstrap_json, bool is_content_script);
void web_extensions_call_handler(WebIDL::CallbackType&, FlatPtr kind, double id, FlatPtr text, FlatPtr json);

// Called by Bindings/Rust/src/web_extensions/extension_api.rs.
double web_extensions_send_request(ExtensionContext&, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json);
void web_extensions_reply(ExtensionContext&, double token, bool has_listeners, bool has_response, FlatPtr response_json, FlatPtr error);
void web_extensions_set_handler(ExtensionContext&, WebIDL::CallbackType&);
}

double web_extensions_send_request(ExtensionContext& context, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json)
{
    auto string = [](FlatPtr raw) { return Utf16String::adopt_raw(raw).to_utf8(); };
    return static_cast<double>(context.send_request(string(namespace_name), string(function_name), string(arguments_json)));
}

void web_extensions_reply(ExtensionContext& context, double token, bool has_listeners, bool has_response, FlatPtr response_json, FlatPtr error)
{
    auto string = [](FlatPtr raw) -> Optional<String> {
        if (!raw)
            return {};
        return Utf16String::adopt_raw(raw).to_utf8();
    };
    auto response = string(response_json);
    auto message = string(error);
    if (!(token >= 0 && token <= static_cast<double>(1ull << 53)) || token != static_cast<double>(static_cast<u64>(token)))
        return;
    context.reply(static_cast<u64>(token), has_listeners, has_response, move(response), move(message));
}

void web_extensions_set_handler(ExtensionContext& context, WebIDL::CallbackType& handler)
{
    context.set_handler(handler);
}

void set_hosted_extension(String uuid, String bootstrap_json)
{
    hosted_extension() = HostedExtension { move(uuid), move(bootstrap_json) };
}

bool process_hosts_extension_pages()
{
    return hosted_extension().has_value();
}

void document_was_created(DOM::Document& document)
{
    auto const& extension = hosted_extension();
    if (!extension.has_value())
        return;
    // Only the documents of the extension's own origin are its pages. A web page that one of them embeds is not.
    auto const& origin = document.origin();
    if (origin.is_opaque() || !URL::is_extension_scheme(origin.scheme().value_or({})) || origin.host().serialize() != extension->uuid)
        return;
    auto window = document.window();
    if (!window || &window->associated_document() != &document)
        return;

    // NB: A document that takes over the Window of the initial about:blank document replaces that document's context,
    //     as the surface script replaces its API objects.
    for (auto& [document_id, document_contexts] : contexts()) {
        document_contexts.remove_all_matching([&](auto const& context) {
            if (!context)
                return true;
            if (context->content_script_extension_uuid().has_value() || context->document().window() != window)
                return false;
            context->tear_down();
            return true;
        });
    }
    contexts().remove_all_matching([](auto const&, auto const& document_contexts) { return document_contexts.is_empty(); });

    auto context = document.heap().allocate<ExtensionContext>(document, OptionalNone {});
    document.web_extension_contexts().append(context);
    contexts().ensure(document.id()).append(context);

    auto& settings = document.relevant_settings_object();
    HTML::TemporaryExecutionContext execution_context { settings };
    auto script = HTML::ClassicScript::create("ladybird-extension-api.js", Utf16String::from_utf8(extension_api_surface_script_source), settings, settings.api_base_url());
    web_extensions_run_surface_script(script, context, Utf16String::from_utf8(extension->bootstrap_json).into_raw(), false);
}

bool create_content_script_context(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial, String const& bootstrap_json, GC::Cell& world_realm)
{
    if (auto existing = find_context(document.id(), extension_uuid)) {
        if (existing->extension_load_serial() == extension_load_serial)
            return true;
        if (existing->extension_load_serial() > extension_load_serial)
            return false;
        // NB: The extension loaded again, so the API of its scripts of the load before stops working, and the Hub
        //     answers the requests of the document's content scripts of the extension only to the new load's scripts.
        existing->tear_down();
        contexts().get(document.id())->remove_all_matching([&](auto const& context) { return context.ptr() == existing; });
    }
    auto context = document.heap().allocate<ExtensionContext>(document, extension_uuid, extension_load_serial);
    document.web_extension_contexts().append(context);
    contexts().ensure(document.id()).append(context);

    auto& settings = document.relevant_settings_object();
    HTML::TemporaryExecutionContext execution_context { settings };
    auto script = HTML::ClassicScript::create("ladybird-extension-api.js", Utf16String::from_utf8(extension_api_surface_script_source), settings, settings.api_base_url(), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No, world_realm);
    web_extensions_run_surface_script(script, context, Utf16String::from_utf8(bootstrap_json).into_raw(), true);
    return true;
}

void document_is_going_away(DOM::Document& document)
{
    if (contexts().is_empty())
        return;
    auto document_contexts = contexts().take(document.id());
    if (!document_contexts.has_value())
        return;
    for (auto const& context : *document_contexts) {
        if (context)
            context->tear_down();
    }
}

void deliver_response(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 request_id, Optional<String> error, Optional<String> result_json)
{
    auto context = find_context(document_id, content_script_extension_uuid);
    if (!context)
        return;
    auto handler = context->handler();
    if (!handler)
        return;
    auto raw = [](Optional<String> const& string) -> FlatPtr { return string.has_value() ? Utf16String::from_utf8(*string).into_raw() : 0; };
    web_extensions_call_handler(*handler, "response"_utf16.into_raw(), static_cast<double>(request_id), raw(error), raw(result_json));
}

bool deliver_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token, String event_name, String arguments_json)
{
    auto context = find_context(document_id, content_script_extension_uuid);
    if (!context || !context->handler())
        return false;
    if (token != 0)
        context->did_receive_event(token);
    auto raw = [](String const& string) { return Utf16String::from_utf8(string).into_raw(); };
    web_extensions_call_handler(*context->handler(), "event"_utf16.into_raw(), static_cast<double>(token), raw(event_name), raw(arguments_json));
    return true;
}

void retire_event(HTML::CrossProcessId document_id, Optional<String> const& content_script_extension_uuid, u64 token)
{
    if (auto context = find_context(document_id, content_script_extension_uuid))
        context->did_retire_event(token);
}

}
